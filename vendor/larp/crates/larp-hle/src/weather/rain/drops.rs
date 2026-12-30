//! The falling drops of the rain sky ([`super::sky`]).
//!
//! The title's rain effect does not follow a weather type's rain. It works
//! its strength out at the camera, from the clouds overhead, and that comes
//! out as 0 under nearly every rain of the seasons: the rain is heard and
//! nothing falls. Before it does so it looks at a place for a strength asked
//! for (three floats: drops, mist, snow; negative for none). While a rain
//! type is shown in free roam, the drops' float there is set to the strength
//! of the two types of the blend, as far as one has become the other.
//!
//! We replace a negative value or a strength we recognize by its bits under
//! the script mutex. A matching title request is indistinguishable from a
//! restored copy and can be cleared. Ours ends when the weather turns dry,
//! when a mission or an atmosphere of a cutscene has the weather, under
//! water, and when the types' table goes. The title keeps a copy of the
//! place over a still scene and puts it back afterwards; ours is taken out
//! of that copy too, also where the copy holds an earlier strength of ours
//! or the title has since asked for one itself.

use std::sync::atomic::{AtomicU32, Ordering};

/// The weather shown: the blend's two types and how far the second has come,
/// and the types that stand in for both (each -1 for none).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Blend {
    pub from: i32,
    pub to: i32,
    pub part: f32,
    /// Forced by a script or a menu.
    pub forced: i32,
    /// Put in the place of both by the weather update.
    pub instead: i32,
}

impl Blend {
    /// How hard it rains in this blend, 0 to 1, by each type's rain.
    pub(super) fn rain(&self, rains: &[f32]) -> f32 {
        let of = |i: i32| usize::try_from(i).ok().and_then(|i| rains.get(i)).copied();
        let rain = if let Some(only) = [self.instead, self.forced].into_iter().find(|&i| i >= 0) {
            of(only)
        } else {
            let part = if self.part.is_finite() { self.part.clamp(0.0, 1.0) } else { 0.0 };
            of(self.from).map(|from| from + (of(self.to).unwrap_or(from) - from) * part)
        };
        rain.unwrap_or(0.0).clamp(0.0, 1.0)
    }
}

/// The title's place for the drops asked for, and its copy of it over a
/// still scene.
#[derive(Clone, Copy)]
pub(super) struct Places<'a> {
    pub asked: &'a AtomicU32,
    pub kept: &'a AtomicU32,
}

/// A strength of ours in one of the places, and the title's "none" it
/// replaced, as bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Lent {
    none: u32,
    ours: u32,
}

/// What stands in the title's places by us. The copy's is kept apart from
/// the one asked for: the title makes it when it likes, and it then holds
/// the strength of that moment, whatever becomes of the other.
#[derive(Debug, Default)]
pub(super) struct Asked {
    live: Option<Lent>,
    copy: Option<Lent>,
}

impl Asked {
    pub(super) const fn new() -> Self {
        Self { live: None, copy: None }
    }

    /// Looks whether the title's copy holds a strength of ours: the one asked
    /// for now, or the one it was already known to hold.
    fn see_copy(&mut self, at: Places<'_>) {
        let kept = at.kept.load(Ordering::Relaxed);
        self.copy = [self.live, self.copy].into_iter().flatten().find(|l| l.ours == kept);
    }

    /// Asks for `rain` (0: for none any more). What stands by us after it.
    pub(super) fn ask(&mut self, at: Places<'_>, rain: f32) -> Option<f32> {
        if rain <= 0.0 {
            self.stop(at);
            return None;
        }
        self.see_copy(at);
        let now = at.asked.load(Ordering::Relaxed);
        // Ours: the one asked for last, or the one the title put back from its copy.
        let none = match [self.live, self.copy].into_iter().flatten().find(|l| l.ours == now) {
            Some(lent) => lent.none,
            None => {
                // The title's, or somebody else's: only a "none" is replaced.
                self.live = None;
                let value = f32::from_bits(now);
                if !(value.is_finite() && value < 0.0) {
                    return None;
                }
                now
            }
        };
        let mut bits = rain.to_bits();
        // The title's own copy of the same strength could not be told from one of ours: the
        // next smaller number.
        if self.copy.is_none() && at.kept.load(Ordering::Relaxed) == bits {
            bits -= 1;
        }
        if bits != now {
            if at.asked.compare_exchange(now, bits, Ordering::Relaxed, Ordering::Relaxed).is_err() {
                self.live = None;
                return None;
            }
            // Copied since the look above: it holds the strength just replaced.
            self.see_copy(at);
        }
        self.live = Some(Lent { none, ours: bits });
        Some(rain)
    }

    /// Takes ours back, also out of the copy the title would restore from.
    pub(super) fn stop(&mut self, at: Places<'_>) {
        self.see_copy(at);
        for Lent { none, ours } in [self.live.take(), self.copy.take()].into_iter().flatten() {
            for place in [at.asked, at.kept] {
                let _ = place.compare_exchange(ours, none, Ordering::Relaxed, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: f32 = -1.0;

    struct World {
        asked: AtomicU32,
        kept: AtomicU32,
        ours: Asked,
    }

    impl World {
        fn new() -> Self {
            let none = || AtomicU32::new(NONE.to_bits());
            Self { asked: none(), kept: none(), ours: Asked::new() }
        }

        fn ask(&mut self, rain: f32) -> Option<f32> {
            self.ours.ask(Places { asked: &self.asked, kept: &self.kept }, rain)
        }

        fn values(&self) -> [f32; 2] {
            [&self.asked, &self.kept].map(|a| f32::from_bits(a.load(Ordering::Relaxed)))
        }
    }

    fn blend(from: i32, to: i32, part: f32) -> Blend {
        Blend { from, to, part, forced: -1, instead: -1 }
    }

    #[test]
    fn the_drops_follow_one_weather_becoming_the_other() {
        let rains = [0.0, 0.5, 1.0];
        assert_eq!(blend(1, 0, 0.0).rain(&rains), 0.5);
        assert_eq!(blend(1, 0, 0.5).rain(&rains), 0.25);
        assert_eq!(blend(1, 0, 1.0).rain(&rains), 0.0);
        assert_eq!(blend(1, 2, 0.5).rain(&rains), 0.75);
        // No second type; a part that is no number, or past its ends.
        assert_eq!(blend(1, -1, 0.7).rain(&rains), 0.5);
        assert_eq!(blend(1, 0, f32::NAN).rain(&rains), 0.5);
        assert_eq!(blend(1, 0, 7.0).rain(&rains), 0.0);
        // No type at all, or one past the table.
        assert_eq!(blend(-1, 1, 0.5).rain(&rains), 0.0);
        assert_eq!(blend(3, 3, 0.0).rain(&rains), 0.0);
        // A forced type stands for both, and the one put in their place goes before it.
        assert_eq!(Blend { forced: 2, ..blend(0, 0, 0.0) }.rain(&rains), 1.0);
        assert_eq!(Blend { forced: 2, instead: 0, ..blend(1, 1, 0.0) }.rain(&rains), 0.0);
    }

    #[test]
    fn what_was_asked_for_is_taken_back_to_the_bit() {
        let mut w = World::new();
        w.asked = AtomicU32::new((-0.25f32).to_bits());
        assert_eq!(w.ask(0.5), Some(0.5));
        assert_eq!(w.ask(0.75), Some(0.75));
        assert_eq!(w.values(), [0.75, NONE]);
        assert_eq!(w.ask(0.0), None);
        assert_eq!(w.values(), [-0.25, NONE]);
        // Nothing of ours is there any more: nothing is written.
        w.asked.store(0.75f32.to_bits(), Ordering::Relaxed);
        assert_eq!(w.ask(0.0), None);
        assert_eq!(w.values(), [0.75, NONE]);
    }

    #[test]
    fn what_somebody_else_asks_for_stays() {
        for theirs in [0.0f32, 0.25, f32::INFINITY, f32::NAN] {
            let mut w = World::new();
            w.asked.store(theirs.to_bits(), Ordering::Relaxed);
            assert_eq!(w.ask(0.5), None);
            assert_eq!(w.ask(0.0), None);
            assert_eq!(w.asked.load(Ordering::Relaxed), theirs.to_bits());
            // While ours stands, too; and once they let go, ours is asked for again.
            let mut w = World::new();
            assert_eq!(w.ask(0.5), Some(0.5));
            w.asked.store(theirs.to_bits(), Ordering::Relaxed);
            assert_eq!(w.ask(0.5), None);
            assert_eq!(w.ask(0.0), None);
            assert_eq!(w.asked.load(Ordering::Relaxed), theirs.to_bits());
            w.asked.store(NONE.to_bits(), Ordering::Relaxed);
            assert_eq!(w.ask(0.5), Some(0.5));
        }
    }

    /// The title copies the place when a still scene starts and restores it
    /// from there: ours must not come back after we let go.
    #[test]
    fn a_still_scene_does_not_bring_ours_back() {
        let mut w = World::new();
        assert_eq!(w.ask(0.5), Some(0.5));
        w.kept.store(w.asked.load(Ordering::Relaxed), Ordering::Relaxed);
        assert_eq!(w.ask(0.0), None);
        assert_eq!(w.values(), [NONE, NONE]);
    }

    impl World {
        /// The title copies the place as a still scene starts, and puts it back as it ends.
        fn copies(&self) {
            self.kept.store(self.asked.load(Ordering::Relaxed), Ordering::Relaxed);
        }

        fn puts_back(&self) {
            self.asked.store(self.kept.load(Ordering::Relaxed), Ordering::Relaxed);
        }
    }

    /// The copy holds an earlier strength of ours than the one that ends.
    #[test]
    fn a_copy_of_an_earlier_strength_is_taken_out_too() {
        // Copied with no look between, and with looks before and after.
        for looks in [false, true] {
            let mut w = World::new();
            assert_eq!(w.ask(0.5), Some(0.5));
            w.copies();
            if looks {
                assert_eq!(w.ask(0.5), Some(0.5));
            }
            assert_eq!(w.ask(0.75), Some(0.75));
            assert_eq!(w.ask(0.25), Some(0.25));
            assert_eq!(w.values(), [0.25, 0.5]);
            assert_eq!(w.ask(0.0), None);
            assert_eq!(w.values(), [NONE, NONE]);
            w.puts_back();
            assert_eq!(w.values(), [NONE, NONE]);
        }
    }

    /// The title asks for a strength itself while its copy holds ours.
    #[test]
    fn a_copy_is_taken_out_after_the_title_asked_for_its_own() {
        for looks in [false, true] {
            let mut w = World::new();
            assert_eq!(w.ask(0.5), Some(0.5));
            w.copies();
            w.asked.store(0.9f32.to_bits(), Ordering::Relaxed);
            if looks {
                assert_eq!(w.ask(0.75), None);
            }
            assert_eq!(w.ask(0.0), None);
            assert_eq!(w.values(), [0.9, NONE]);
        }
    }

    /// The still scene ends while it still rains: the strength put back is ours,
    /// and goes on from there.
    #[test]
    fn a_strength_put_back_from_the_copy_is_known_as_ours() {
        for theirs in [false, true] {
            let mut w = World::new();
            assert_eq!(w.ask(0.5), Some(0.5));
            w.copies();
            assert_eq!(w.ask(0.75), Some(0.75));
            if theirs {
                w.asked.store(0.9f32.to_bits(), Ordering::Relaxed);
                assert_eq!(w.ask(0.75), None);
            }
            w.puts_back();
            assert_eq!(w.ask(0.25), Some(0.25));
            assert_eq!(w.values(), [0.25, 0.5]);
            // Put back once more, and the rain ends before another look.
            w.puts_back();
            assert_eq!(w.ask(0.0), None);
            assert_eq!(w.values(), [NONE, NONE]);
        }
    }

    /// A copy with a strength of the title's own stays, also one as strong as ours.
    #[test]
    fn the_titles_own_copy_stays() {
        for theirs in [0.25f32, 0.5] {
            let mut w = World::new();
            w.kept.store(theirs.to_bits(), Ordering::Relaxed);
            assert_eq!(w.ask(0.5), Some(0.5));
            assert_eq!(w.ask(0.5), Some(0.5));
            assert_eq!(w.ask(0.0), None);
            assert_eq!(w.values(), [NONE, theirs]);
        }
    }
}
