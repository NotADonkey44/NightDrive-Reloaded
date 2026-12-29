//! The light probes' spacing after a change of the global illumination
//! setting, build 1.0.2.1 only: off with `LARP_GI_PROBE_LIMIT=0`.
//!
//! **What goes wrong.** The title gathers bounced light with probes on the
//! screen, on two grids: rays go out from the first, the filters behind them
//! work on the second. When it makes them for a setting it takes the
//! setting's own spacing for the second, but no more than a limit in its
//! globals ([`LIMIT`]), and then writes the outcome over the limit. The limit
//! starts at 32 pixels, the spacing of every setting but Ultra, which has 8.
//! So a choice of Ultra leaves 8 there, and High, Medium and Low get 8 from
//! then on until the game is started again: sixteen times the probes on the
//! second grid, at Ultra's cost, over rays that went out for one in sixteen,
//! which shows as dark dots in the shade. Consoles never change the setting
//! while the game runs.
//!
//! **What this does.** The load of the limit ([`LOAD`]) becomes the number 32,
//! so what an earlier setting left there is not read. Each setting gets its
//! own spacing, as at a fresh start; nothing else of the title changes.
//!
//! The fault and the places are Hustler's (CoinTosser) and LMB's
//! (larp-more-better, `gi_probe_latch.rs`).

use larp_loader::{HookSet, HookSetError};

const RETAIL_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const SWITCH: &str = "LARP_GI_PROBE_LIMIT";

/// The limit of the second grid's spacing in pixels, a dword of the title's.
const LIMIT: usize = 0x6b4_dc88;
/// What it is before the title runs.
const RETAIL_LIMIT: u32 = 32;
/// The load of it: `mov r15d, [rip + ..]`.
const LOAD: usize = 0x1ee_803f;
const LOAD_CODE: [u8; 7] = [0x44, 0x8B, 0x3D, 0x42, 0x5C, 0xC6, 0x04];
/// `mov r15d, 32 ; nop`
const LOAD_NUMBER: [u8; 7] = [0x41, 0xBF, RETAIL_LIMIT as u8, 0, 0, 0, 0x90];
/// Where the smaller one is taken: `cmp r15d, esi ; cmovae r15d, esi`, the
/// setting's own spacing in `esi`.
const SMALLER: usize = 0x1ee_805e;
const SMALLER_CODE: [u8; 7] = [0x41, 0x39, 0xF7, 0x44, 0x0F, 0x43, 0xFE];

/// What [`install`] does, from the switch and the build alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    /// `LARP_GI_PROBE_LIMIT=0`: the title's own code.
    Off,
    /// Not the build the places are for.
    OtherBuild,
    Patch,
}

fn start(asked: Option<bool>, blake3_hex: &str) -> Start {
    if asked == Some(false) {
        Start::Off
    } else if !blake3_hex.eq_ignore_ascii_case(RETAIL_BUILD) {
        Start::OtherBuild
    } else {
        Start::Patch
    }
}

/// Puts the number in the place of the load when the image (BLAKE3
/// `blake3_hex`, `size` bytes at `base`) is the retail build and both places
/// and the limit are as expected; one line in the log either way.
///
/// # Safety
/// `[base, base + size)` is the mapped title image; no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize, size: usize) {
    match start(larp_core::switch::asked(SWITCH), blake3_hex) {
        Start::Off => tracing::info!("light probes: off ({SWITCH}=0), the game's own spacing after a change of the setting"),
        Start::OtherBuild => tracing::info!("light probes: not for this build (1.0.2.1 only), nothing changed"),
        // SAFETY: the retail image, by its hash; no title thread runs yet.
        Start::Patch => match unsafe { patch(base, size) } {
            Ok(()) => tracing::info!("light probes: each global illumination setting gets its own spacing, after Ultra too"),
            Err(e) => tracing::warn!("light probes: left as the game has them: {e}"),
        },
    }
}

/// # Safety
/// `[base, base + size)` is mapped memory whose code no thread executes; if it
/// holds what is expected below, it is the title's code there.
unsafe fn patch(base: usize, size: usize) -> Result<(), HookSetError> {
    let mut set = HookSet::new();
    set.expect("the limit of the light probes' spacing", LIMIT, &RETAIL_LIMIT.to_le_bytes());
    set.expect("the smaller of the light probes' spacings", SMALLER, &SMALLER_CODE);
    set.patch("the load of the light probes' limit", LOAD, &LOAD_CODE, &LOAD_NUMBER);
    // SAFETY: as this function's contract; the number goes to the register the
    // load wrote, and neither instruction touches the flags.
    unsafe { set.place(base, size) }.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_for_the_retail_build_unless_an_off_word() {
        assert_eq!(start(None, RETAIL_BUILD), Start::Patch);
        assert_eq!(start(Some(true), &RETAIL_BUILD.to_ascii_uppercase()), Start::Patch);
        assert_eq!(start(Some(false), RETAIL_BUILD), Start::Off);
        assert_eq!(start(None, "00"), Start::OtherBuild);
    }

    #[test]
    fn the_load_reads_the_limit() {
        let way = i32::from_le_bytes(LOAD_CODE[3..].try_into().unwrap());
        assert_eq!((LOAD + LOAD_CODE.len()).wrapping_add_signed(way as isize), LIMIT);
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    mod code {
        use super::*;
        use crate::testtitle::Title;

        const SIZE: usize = 0x0ac0_0000;

        /// The two places as the title has them, made a function of the
        /// setting's own spacing that gives the second grid's and writes it
        /// over the limit.
        fn title() -> Title {
            let title = Title::new();
            title.put(LIMIT, RETAIL_LIMIT);
            // push r15 ; push rsi ; mov esi, ecx
            title.put(LOAD - 5, [0x41u8, 0x57, 0x56, 0x89, 0xCE]);
            title.put(LOAD, [0x90u8; SMALLER - LOAD]);
            title.put(LOAD, LOAD_CODE);
            title.put(SMALLER, SMALLER_CODE);
            // mov [rip + ..], r15d ; mov eax, r15d ; pop rsi ; pop r15 ; ret
            let end = SMALLER + SMALLER_CODE.len();
            title.put(end, [0x44u8, 0x89, 0x3D]);
            title.put(end + 3, (LIMIT - (end + 7)) as u32);
            title.put(end + 7, [0x44u8, 0x89, 0xF8, 0x5E, 0x41, 0x5F, 0xC3]);
            title
        }

        /// The second grid's spacing for each of `settings`, chosen in turn.
        fn chosen(title: &Title, settings: &[u32]) -> Vec<u32> {
            // SAFETY: the function `title` laid out, with the registers it changes kept.
            let make: extern "C" fn(u32) -> u32 = unsafe { std::mem::transmute(title.base + LOAD - 5) };
            settings.iter().map(|&own| make(own)).collect()
        }

        #[test]
        fn a_lower_setting_gets_its_own_spacing_after_ultra() {
            const ULTRA: u32 = 8;
            const HIGH: u32 = 32;
            let settings = [HIGH, ULTRA, HIGH, ULTRA, HIGH];
            assert_eq!(chosen(&title(), &settings), [32, 8, 8, 8, 8], "the title's own");
            let title = title();
            // SAFETY: laid out above; nothing runs it now.
            unsafe { patch(title.base, SIZE) }.unwrap();
            assert_eq!(chosen(&title, &settings), settings);
        }

        #[test]
        fn anything_unexpected_leaves_the_title_as_it_is() {
            let changes: [fn(&Title); 3] = [
                |t| t.put(LIMIT, 16u32),
                |t| t.put(SMALLER + 5, 0x42u8),
                |t| t.put(LOAD + 3, 0x43u8),
            ];
            for change in changes {
                let title = title();
                change(&title);
                // SAFETY: committed by `title`.
                let load = || unsafe { std::ptr::read((title.base + LOAD) as *const [u8; 7]) };
                let before = load();
                // SAFETY: laid out above; nothing runs it.
                assert!(unsafe { patch(title.base, SIZE) }.is_err());
                assert_eq!(load(), before);
            }
        }
    }
}
