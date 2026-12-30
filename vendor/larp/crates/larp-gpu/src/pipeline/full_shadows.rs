//! The sun's shadows computed for every pixel.
//!
//! The title resolves its shadow maps into a screen mask one 16 x 16-pixel tile per thread
//! group, each kind of tile with its own program (`CS_ShadowRenderTiled*`). The `CB`
//! programs (8 x 16 threads) compute one pixel of each horizontal pair, which one by the row
//! and the frame, and store its value for both, whatever the depth of the second. On a
//! see-through mesh, drawn as a dither with holes, the computed pixel can lie behind a hole:
//! the mesh beside it then takes the background's shadow, and sunlit mesh shows slanted
//! stripes that slide with the frames.
//!
//! Each `CB` program has a full-size one (16 x 16 threads) that the title makes and runs
//! as well, for other tiles: the same tile per group, root parameters, descriptors read and
//! targets written. So a list that binds the `CB` one is given the full-size one, once its host
//! pipeline is made. This differs from the console on purpose, and costs up to twice the
//! shadow samples in those tiles. `LARP_FULL_SUN_SHADOWS=0` leaves the title's choice.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Pipeline, Shader, make, pipeline};
use crate::object::This;

/// A tile program in its two sizes, by the hashes the log names them with.
struct Pair {
    half: &'static str,
    full: &'static str,
}

const PAIRS: [Pair; 6] = [
    // CS_ShadowRenderTiledMiscCB, CS_ShadowRenderTiledMisc
    Pair { half: "804b342cb4b9d1e9", full: "65de113e23fa4fdd" },
    // CS_ShadowRenderTiledCascadesCB, CS_ShadowRenderTiledCascades
    Pair { half: "be6ce5d849d51127", full: "191ecaed66eea3b1" },
    // CS_ShadowRenderTiledCascadesAlphaCB, CS_ShadowRenderTiledCascadesAlpha
    Pair { half: "922e1d0ee1e19a85", full: "ab5455fc6abb804f" },
    // CS_ShadowRenderTiledCascadesCBPPPC, CS_ShadowRenderTiledCascadesPPPC
    Pair { half: "20b78ee12ecdb57d", full: "ce79e9eba7ae0348" },
    // CS_ShadowRenderTiledMiscCBPPPC, CS_ShadowRenderTiledMiscPPPC
    Pair { half: "56f3bf2d9388e5a7", full: "466ec41d3f9d24c0" },
    // CS_ShadowRenderTiledCascadesAlphaCBPPPC, CS_ShadowRenderTiledCascadesAlphaPPPC
    Pair { half: "f133e35efed2a48a", full: "d7db57731ada919b" },
];

/// Binds of a half-size program left as they were, its full-size one not made.
static NOT_MADE: AtomicU64 = AtomicU64::new(0);

/// What a list binds for a pipeline of the title's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    /// No half-size program: the title's.
    Titles,
    /// This full-size one.
    Full(This),
    /// The title's half-size one, as the host has no pipeline of the full-size one: a tile
    /// left out would have no shadow at all.
    NotMade,
}

/// Where the full-size pipelines are found: the address of a [`Pipeline`] of our own per
/// pair, never freed, so a list may hold it whatever the title releases.
struct Kept([OnceLock<usize>; PAIRS.len()]);

impl Kept {
    const fn new() -> Self {
        Self([const { OnceLock::new() }; PAIRS.len()])
    }

    /// Keeps a pipeline like `made` if it is the first of a full-size program.
    fn keep(&self, made: &Pipeline) {
        let [shader] = &made.shaders[..] else { return };
        let Some(pair) = PAIRS.iter().position(|p| is(shader, p.full)) else { return };
        self.0[pair].get_or_init(|| {
            let ours = Pipeline::new(made.shaders.clone(), made.host.clone(), made.builder);
            Box::into_raw(Box::new(ours)) as usize
        });
    }

    fn choice(&self, this: This) -> Choice {
        if this.is_null() {
            return Choice::Titles;
        }
        let Some(pair) = pipeline(this).half_shadows else { return Choice::Titles };
        match self.0[pair].get() {
            Some(&full) if make::peek(&pipeline(full as This).host).is_some() => Choice::Full(full as This),
            _ => Choice::NotMade,
        }
    }
}

static KEPT: Kept = Kept::new();

fn is(shader: &Shader, hash: &str) -> bool {
    shader.stage == "compute" && shader.hash == hash
}

/// The pair whose half-size program `shaders` is.
pub(super) fn half(shaders: &[std::sync::Arc<Shader>]) -> Option<usize> {
    let [shader] = shaders else { return None };
    PAIRS.iter().position(|p| is(shader, p.half))
}

/// Whether the title's half-size programs give way (`LARP_FULL_SUN_SHADOWS`).
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::switch::asked("LARP_FULL_SUN_SHADOWS").unwrap_or(true);
        if !on {
            tracing::info!("sun shadows: half of the pixels computed where the title asks so (LARP_FULL_SUN_SHADOWS=0)");
        }
        on
    })
}

/// The title made the pipeline `made`.
pub(crate) fn created(made: &Pipeline) {
    if on() {
        KEPT.keep(made);
    }
}

/// The pipeline a list binds when the title binds `this`: `this`, or for a half-size sun
/// shadow program the full-size one.
pub(crate) fn chosen(this: This) -> This {
    match KEPT.choice(this) {
        Choice::Full(full) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::info!("sun shadows: every pixel computed, no half-size tiles (LARP_FULL_SUN_SHADOWS=0 for the title's own; said once)");
            });
            full
        }
        Choice::NotMade => {
            // Relaxed: a count for the report alone.
            if on() {
                NOT_MADE.fetch_add(1, Ordering::Relaxed);
            }
            this
        }
        Choice::Titles => this,
    }
}

/// The report's line on the binds that kept a half-size program since the last one.
pub(crate) fn line() {
    if let Some(line) = line_of(NOT_MADE.swap(0, Ordering::Relaxed)) {
        tracing::info!("{line}");
    }
}

fn line_of(not_made: u64) -> Option<String> {
    (not_made > 0).then(|| {
        format!("  sun shadows since the last line: {not_made} binds left half-size, the full-size program not made yet")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{test_ready_pipeline, test_refused_pipeline};
    use std::sync::Arc;

    fn title(hash: &str) -> Box<Pipeline> {
        test_ready_pipeline(true, hash, 0)
    }

    fn at(p: &Pipeline) -> This {
        std::ptr::from_ref(p).cast()
    }

    #[test]
    fn each_half_size_program_gives_way_to_its_own_full_size_one() {
        let kept = Kept::new();
        // Kept in another order than the table's.
        for p in PAIRS.iter().rev() {
            kept.keep(&title(p.full));
        }
        for p in &PAIRS {
            let half = title(p.half);
            let Choice::Full(chosen) = kept.choice(at(&half)) else { panic!("{} stays", p.half) };
            assert_eq!(pipeline(chosen).shaders[0].hash, p.full, "for {}", p.half);
        }
    }

    #[test]
    fn every_other_pipeline_stays() {
        let kept = Kept::new();
        for p in &PAIRS {
            kept.keep(&title(p.full));
        }
        // CS_ShadowRenderTiledMiscHair, which has one size only; a full-size program; and a
        // half-size one's hash on another stage.
        for other in [
            title("240cb516c1af0bc3"),
            title(PAIRS[0].full),
            test_ready_pipeline(false, PAIRS[0].half, 0),
        ] {
            assert_eq!(kept.choice(at(&other)), Choice::Titles, "{}", other.shaders[0].hash);
        }
        assert_eq!(kept.choice(std::ptr::null()), Choice::Titles);
    }

    #[test]
    fn the_half_size_program_runs_until_the_full_size_one_can() {
        let kept = Kept::new();
        let half = title(PAIRS[0].half);
        assert_eq!(kept.choice(at(&half)), Choice::NotMade, "none is there");
        // Another pair's is no stand-in.
        kept.keep(&title(PAIRS[1].full));
        assert_eq!(kept.choice(at(&half)), Choice::NotMade, "another pair's");
        // The host refused it.
        kept.keep(&test_refused_pipeline(PAIRS[0].full, false));
        assert_eq!(kept.choice(at(&half)), Choice::NotMade, "refused");
    }

    #[test]
    fn the_kept_pipeline_outlives_the_titles() {
        let kept = Kept::new();
        let full = title(PAIRS[0].full);
        let host = Arc::downgrade(&full.host);
        kept.keep(&full);
        let theirs = at(&full);
        drop(full);
        let half = title(PAIRS[0].half);
        let Choice::Full(chosen) = kept.choice(at(&half)) else { panic!("it is gone") };
        assert_ne!(chosen, theirs);
        assert!(host.upgrade().is_some_and(|h| Arc::ptr_eq(&h, &pipeline(chosen).host)));
    }

    #[test]
    fn the_report_says_only_binds_left_half_size() {
        assert_eq!(line_of(0), None);
        assert!(line_of(37).is_some_and(|l| l.contains(": 37 binds left half-size")));
    }
}
