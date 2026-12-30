//! Lamps keep their fine shadows farther away (`LARP_LAMP_SHADOW_REACH`, 1 by
//! default, the title's own).
//!
//! The title gives a lamp that throws a shadow one of the shadow maps it made
//! at its start, a fine or a coarse one. It goes by two things: whether the
//! lamp is inside a sphere around the camera, and a rank, how large the
//! lamp's light is in the picture. The rank follows the size the picture is
//! rendered at, so an upscaler's lower modes make the shadows coarser too.
//!
//! With a factor above 1 the sphere is that much larger and every rank that
//! much higher. The order of the lamps stays the title's, and so do its
//! maps, their sizes and their number: it takes no more card memory. More
//! lamps are drawn into fine maps, which costs time where many are near.
//!
//! Both of the title's functions are replaced or neither counts: until both
//! are in place the factor is 1, and each does what the title's own does.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use larp_game::hooks::LampReach;

const SWITCH: &str = "LARP_LAMP_SHADOW_REACH";
/// The farthest reach taken.
const FARTHEST: f32 = 2.5;

/// Requested and active factors, as `f32` bits.
static PENDING: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static FACTOR: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
/// The title's functions as they were.
static SPHERE: AtomicUsize = AtomicUsize::new(0);
static TIER: AtomicUsize = AtomicUsize::new(0);
/// Where the title keeps the float that goes with the sphere; 0 once it is dealt with.
static RATIO_AT: AtomicUsize = AtomicUsize::new(0);

/// What the title sets that float to when it starts.
const RATIO: f32 = 2.25;

/// The factor `asked` for: a number from 1 to [`FARTHEST`], else `None`.
fn factor(asked: Option<f32>) -> Option<f32> {
    asked.filter(|f| (1.0..=FARTHEST).contains(f))
}

/// A size or a rank of the title's, `by` times as large; what is no positive number stays.
fn larger(value: f32, by: f32) -> f32 {
    if by != 1.0 && value.is_finite() && value > 0.0 { (value * by).min(f32::MAX) } else { value }
}

fn in_play() -> f32 {
    f32::from_bits(FACTOR.load(Ordering::Acquire))
}

/// In place of the title's function that makes the sphere (x, y, z, radius) and says whether there is one.
extern "system" fn sphere(out: *mut f32, a: f32, b: f32) -> u8 {
    // SAFETY: the title's function as it was, with its signature, stored before the first call can come here.
    let own: extern "system" fn(*mut f32, f32, f32) -> u8 = unsafe { std::mem::transmute(SPHERE.load(Ordering::Acquire)) };
    let made = own(out, a, b);
    if made == 0 || out.is_null() {
        return made;
    }
    // The title sets the ratio while it starts, so it is there now and was not when the hooks went in.
    if RATIO_AT.load(Ordering::Acquire) != 0 {
        let at = RATIO_AT.swap(0, Ordering::AcqRel) as *mut f32;
        if !at.is_null() {
            let by = f32::from_bits(PENDING.load(Ordering::Relaxed));
            // SAFETY: aligned writable title data, read downstream on this thread.
            // Only the thread that claimed the address can publish a new factor.
            if unsafe { scale_ratio(at, by) }.is_err() {
                tracing::warn!("lamp shadows: unexpected ratio, the original reach stays");
                return made;
            }
            FACTOR.store(by.to_bits(), Ordering::Release);
        }
    }
    let by = in_play();
    if by == 1.0 {
        return made;
    }
    // SAFETY: the title just filled the four floats.
    unsafe { *out.add(3) = larger(*out.add(3), by) };
    made
}

/// The title's ratio at `at` made `by` times as large, if it is what the title sets.
///
/// # Safety
/// `at` is an aligned float that may be written.
unsafe fn scale_ratio(at: *mut f32, by: f32) -> Result<(), f32> {
    // SAFETY: the caller's float.
    unsafe {
        let found = at.read_volatile();
        if found != RATIO {
            return Err(found);
        }
        at.write_volatile(RATIO * by);
    }
    Ok(())
}

/// In place of the title's function that says by its rank which maps a lamp takes from.
extern "system" fn tier(kind: u32, rank: f32, flags: u32, force: u8) -> u8 {
    // SAFETY: as in `sphere`.
    let own: extern "system" fn(u32, f32, u32, u8) -> u8 = unsafe { std::mem::transmute(TIER.load(Ordering::Acquire)) };
    own(kind, larger(rank, in_play()), flags, force)
}

/// Replaces the two functions at `sphere_at` and `tier_at` and arms the ratio check.
///
/// # Safety
/// `base + l` is the image of the build `l` is for, and no title code runs yet.
unsafe fn place(l: &LampReach, base: usize, by: f32) -> Result<(), larp_loader::DetourError> {
    let (s, t) = (&l.sphere, &l.tier);
    // Check both before replacing either. No title thread runs during installation.
    for f in [s, t] {
        let address = base + f.rva;
        // SAFETY: both entries belong to this exact mapped image.
        if unsafe { std::slice::from_raw_parts(address as *const u8, f.entry.len()) } != f.entry {
            return Err(larp_loader::DetourError::OtherCode(address));
        }
    }
    // SAFETY: the caller's promise; `detour` compares the bytes before it writes, and the hooks have the
    // functions' signatures.
    unsafe {
        larp_loader::detour(base + s.rva, s.entry, s.rip_relative, sphere as *const () as usize, &SPHERE)?;
        larp_loader::detour(base + t.rva, t.entry, t.rip_relative, tier as *const () as usize, &TIER)?;
    }
    PENDING.store(by.to_bits(), Ordering::Relaxed);
    RATIO_AT.store(base + l.ratio, Ordering::Release);
    Ok(())
}

/// Puts the reach asked for in place, for the title at `base`.
///
/// # Safety
/// `base` is the mapped image whose hash is `blake3_hex`, and no title code runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    let asked = larp_core::switch::number::<f32>(SWITCH);
    let Some(by) = factor(asked) else {
        if let Some(asked) = asked {
            tracing::warn!("lamp shadows: {SWITCH}={asked} is not from 1 to {FARTHEST}, the title's own reach stays");
        }
        return;
    };
    if by == 1.0 {
        return;
    }
    let Some(l) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.lamp_reach.as_ref()) else {
        tracing::warn!("lamp shadows: no places for this version of the game, its own reach stays");
        return;
    };
    // SAFETY: the caller's promise, and the table is for this exact image.
    match unsafe { place(l, base, by) } {
        Ok(()) => tracing::info!("lamp shadows: requested reach {by}, waiting for the initial ratio"),
        Err(e) => tracing::warn!("lamp shadows: the title's own reach stays: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reach_is_a_number_from_one_to_two_and_a_half() {
        for ok in [1.0, 1.5, 2.0, 2.5] {
            assert_eq!(factor(Some(ok)), Some(ok));
        }
        for bad in [Some(0.0), Some(0.99), Some(2.51), Some(-2.0), Some(f32::NAN), Some(f32::INFINITY), None] {
            assert_eq!(factor(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_a_positive_number_grows() {
        assert_eq!(larger(2.0, 2.5), 5.0);
        assert_eq!(larger(f32::MAX, 2.5), f32::MAX);
        for odd in [0.0, -1.0, f32::INFINITY] {
            assert_eq!(larger(odd, 2.5), odd);
        }
        assert!(larger(f32::NAN, 2.5).is_nan());
    }

    #[test]
    fn the_ratio_grows_only_from_the_titles_own_value() {
        let mut ratio = RATIO;
        // SAFETY: this test's own float.
        assert_eq!(unsafe { scale_ratio(&mut ratio, 2.0) }, Ok(()));
        assert_eq!(ratio, 4.5);
        // SAFETY: as above.
        assert_eq!(unsafe { scale_ratio(&mut ratio, 2.0) }, Err(4.5));
        assert_eq!(ratio, 4.5);
    }

    extern "system" fn title_sphere(out: *mut f32, a: f32, b: f32) -> u8 {
        // SAFETY: the test's four floats.
        unsafe { std::slice::from_raw_parts_mut(out, 4) }.copy_from_slice(&[1.0, 2.0, 3.0, a + b]);
        u8::from(a > 0.0)
    }

    /// The first map tier from a rank of 10 on, unless forced; the other arguments in the high bits.
    extern "system" fn title_tier(kind: u32, rank: f32, flags: u32, force: u8) -> u8 {
        u8::from(rank >= 10.0 || force != 0) | (kind as u8) << 4 | (flags as u8) << 6
    }

    #[test]
    fn a_factor_moves_the_sphere_and_the_rank_and_one_changes_nothing() {
        SPHERE.store(title_sphere as *const () as usize, Ordering::Release);
        TIER.store(title_tier as *const () as usize, Ordering::Release);
        let mut ratio = RATIO;
        let mut out = [0.0f32; 4];

        assert_eq!(sphere(out.as_mut_ptr(), 4.0, 6.0), 1);
        assert_eq!(out, [1.0, 2.0, 3.0, 10.0]);
        assert_eq!(tier(1, 5.0, 2, 0), 0x90, "a rank of 5 is the second tier");

        let mut unexpected = 4.5f32;
        PENDING.store(2.0f32.to_bits(), Ordering::Relaxed);
        RATIO_AT.store(&raw mut unexpected as usize, Ordering::Release);
        assert_eq!(sphere(out.as_mut_ptr(), 4.0, 6.0), 1);
        assert_eq!((unexpected, out[3], tier(1, 5.0, 2, 0)), (4.5, 10.0, 0x90));

        RATIO_AT.store(&raw mut ratio as usize, Ordering::Release);
        assert_eq!(tier(1, 5.0, 2, 0), 0x90, "waiting for the ratio");
        // No sphere made: nothing touched, the ratio neither.
        assert_eq!(sphere(out.as_mut_ptr(), -4.0, 6.0), 0);
        assert_eq!((out[3], RATIO_AT.load(Ordering::Acquire) != 0), (2.0, true));
        for _ in 0..2 {
            assert_eq!(sphere(out.as_mut_ptr(), 4.0, 6.0), 1);
            assert_eq!(out, [1.0, 2.0, 3.0, 20.0], "the place stays, the radius doubles");
        }
        // Scaled once, not at each call.
        assert_eq!(RATIO_AT.load(Ordering::Acquire), 0);
        assert_eq!(ratio, 4.5);
        assert_eq!(tier(1, 5.0, 2, 0), 0x91, "as a rank of 10, the other arguments as they came");
        assert_eq!(tier(1, 4.9, 2, 0), 0x90);
        assert_eq!(tier(0, 0.0, 0, 1), 1);
        PENDING.store(1.0f32.to_bits(), Ordering::Relaxed);
        FACTOR.store(1.0f32.to_bits(), Ordering::Release);
    }
}
