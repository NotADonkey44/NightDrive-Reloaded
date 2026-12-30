//! Ray-traced reflections at the full render size at global illumination
//! High, as at Ultra.
//!
//! The title keeps one row per GI tier in its ray-tracing quality table
//! (stride 0x100). Three dwords of a row, at +0x20, +0x24 and +0x28, are the
//! reflection size shifts: the stochastic reflection reset (`SR_RESET`)
//! makes every reflection texture at the render size divided by
//! `1 << shift`. Retail High has `[1, 1, 1]` (half size, one ray per 4 x 4
//! block of the screen a frame), Ultra `[0, 0, 0]`. Beside the table, one
//! byte (`SR_UPSCALE`) says whether the trace result is upscaled to the
//! render size; retail keeps it at 1 for every tier, Ultra too, so at Ultra
//! full-size textures go through the half-size upscale (the 8 x 8 dot grid
//! on cars and metal).
//!
//! So, at start, the High row's shifts are set to 0 when they are retail,
//! and `SR_UPSCALE` follows the tier: 0 when the live tier's reflections
//! are full size, 1 below. It is set at the entry of `SR_RESET`, which the
//! title runs when the tier changes, before it sizes the textures, and as the
//! title's render thread begins a frame ([`frame`]): for the start, and in
//! case the title writes the byte back. GI's own values in the High row
//! (probe spacing, passes, roughness) stay High's.
//!
//! Why both places: the GI setting is one whose change waits for the title's
//! frame reset (`larp_game::settings::When::Reset`), and the title runs that
//! reset on another thread than its frames, in every run looked at. Nor is the
//! setting always there yet when `SR_RESET` is entered: at the start with GI at
//! High the entry still found Medium, while the textures came out at the full
//! size. The byte then stayed at 1 for the whole run, as a frame's begin left it
//! alone after a reset on another thread: blue and black stripes on cars and
//! metal. So the frames keep it in step whatever thread the resets are on. A
//! frame that begins between the commit of the setting and its reset has the
//! byte of the new size over textures of the old one; that ends with the reset.
//!
//! On a Radeon RX 6000 or 7000 under Windows High keeps the game's own half size
//! while more than [`MOST_DRAWN`] pixels are drawn: Hustler AMD lost an RX 7900
//! XT with all of 3840x2160 drawn, two seconds after the world was there, at
//! every start, and never with the half size. The size asked about is the one
//! the reset is about to size the textures from ([`DRAWN`]), what is drawn and
//! not the window, and it is asked at each reset: the title runs one after every
//! change of the resolution, the upscaler or its quality. `1` takes the full
//! size there too. Ultra is at the full size by the game's own numbers and stays
//! so, as in Hustler AMD; the log then says once what is known of it.
//!
//! `LARP_RT_HIGH_FULL_REFLECTIONS=0` is the game's own path at every tier:
//! nothing of the image is read, changed or hooked, so High stays at half
//! size and Ultra keeps the game's upscale byte.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicUsize, Ordering::Relaxed};

use larp_loader::callhook::{self, Regs};

/// The retail build these offsets are for (1.0.2.1, the BLAKE3 of the exe).
const RETAIL_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The ray-tracing quality table's High (tier 2) and Ultra (tier 3) rows.
const HIGH_ROW: usize = 0x6b4_d960;
const ULTRA_ROW: usize = 0x6b4_da60;
/// A row's three reflection size shifts.
const SHIFTS: [usize; 3] = [0x20, 0x24, 0x28];
/// The live GI tier (0 Low .. 3 Ultra), a dword.
const GI_TIER: usize = 0x6b4_def4;
/// The reflection upscale byte: 1 upscales a half-size trace result.
const SR_UPSCALE: usize = 0x6b4_df58;
/// `SR_RESET`: push rbp ; push r15 ; push r14 ; push r13.
const SR_RESET: usize = 0x1ee_a9e0;
const SR_RESET_PROLOGUE: [u8; 7] = [0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55];

/// `SR_RESET` sizes the textures only while this byte is 1.
const SR_MAKES: usize = 0x876_e10c;
/// Where its argument has the GI tier it makes them for, a dword.
const SR_TIER: usize = 0x58;
/// The title's two functions that `SR_RESET` asks for the width and the height
/// that are drawn, with its own argument, and their code.
const DRAWN: [usize; 2] = [0x7b_4dc0, 0x7b_4d80];
const DRAWN_WIDTH_CODE: [u8; 60] = [
    0x56, 0x48, 0x83, 0xEC, 0x50, 0x4C, 0x8D, 0x44, 0x24, 0x3C, 0x48, 0x8D, 0x54, 0x24, 0x40, 0x48, 0x8D, 0x74, 0x24, 0x44,
    0x48, 0x8D, 0x44, 0x24, 0x38, 0x4C, 0x89, 0x44, 0x24, 0x28, 0x48, 0x89, 0x54, 0x24, 0x20, 0x48, 0x8D, 0x54, 0x24, 0x4C,
    0x4C, 0x8D, 0x44, 0x24, 0x48, 0x49, 0x89, 0xF1, 0x48, 0x89, 0x44, 0x24, 0x30, 0xE8, 0x16, 0x00, 0x00, 0x00, 0x8B, 0x06,
];
const DRAWN_HEIGHT_CODE: [u8; 63] = [
    0x56, 0x48, 0x83, 0xEC, 0x50, 0x48, 0x8D, 0x54, 0x24, 0x3C, 0x48, 0x8D, 0x44, 0x24, 0x38, 0x48, 0x8D, 0x74, 0x24, 0x40,
    0x4C, 0x8D, 0x44, 0x24, 0x48, 0x4C, 0x8D, 0x4C, 0x24, 0x44, 0x48, 0x89, 0x54, 0x24, 0x28, 0x48, 0x8D, 0x54, 0x24, 0x4C,
    0x48, 0x89, 0x44, 0x24, 0x30, 0x48, 0x89, 0x74, 0x24, 0x20, 0xE8, 0x59, 0x00, 0x00, 0x00, 0x8B, 0x06, 0x48, 0x83, 0xC4,
    0x50, 0x5E, 0xC3,
];
/// The most pixels High has the full size for on these cards. Hustler AMD's RX 7900 XT was fine at
/// 2960x1664 and lost at 3840x2160; the common size next above the first is taken, 0.6 % more.
const MOST_DRAWN: i64 = 3440 * 1440;

/// Whether High is at the full render size now: off only while the limit above holds.
static HIGH_FULL: AtomicBool = AtomicBool::new(true);

/// Whether GI `tier` traces reflections at the full render size once
/// [`install`] has set the High row: Ultra, and High unless too much is drawn for the card.
fn full_at(tier: i32) -> bool {
    tier > 2 || tier == 2 && HIGH_FULL.load(Relaxed)
}

/// Whether the drawn size bears on High: on a Radeon RX 6000 or 7000 under Windows, unless the
/// switch asks for the full size.
fn limited(asked: Option<bool>, radeon: bool) -> bool {
    radeon && asked != Some(true)
}

/// Whether High takes the full size on such a card with `width` x `height` drawn.
fn has_room(width: i32, height: i32) -> bool {
    i64::from(width) * i64::from(height) <= MOST_DRAWN
}

/// What [`install`] does with the image, from the switch and the build
/// alone: decided before anything of the image is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    /// `LARP_RT_HIGH_FULL_REFLECTIONS=0`: the game's own path at every tier.
    Off,
    /// Not the build the offsets are for.
    OtherBuild,
    /// Check the globals and the reset's first bytes, then set and hook.
    Look,
}

fn start(wanted: bool, blake3_hex: &str) -> Start {
    if !wanted {
        Start::Off
    } else if !blake3_hex.eq_ignore_ascii_case(RETAIL_BUILD) {
        Start::OtherBuild
    } else {
        Start::Look
    }
}

/// The mapped title image, 0 until [`install`] placed the hook.
static BASE: AtomicUsize = AtomicUsize::new(0);
/// The GI tier [`say_tier`] last said in the log (`i32::MIN` before the first).
static LOGGED_TIER: AtomicI32 = AtomicI32::new(i32::MIN);
/// Serializes [`sync`]'s read of the tier and write of the upscale byte across its two callers,
/// the `SR_RESET` entry hook and [`frame`], which are not on one thread. Unserialized one
/// could read the old tier, the other change it, size the textures and write the new byte, and the
/// first then write its stale one over it (full-size Ultra textures through the half-size upscale:
/// the dot grid). It orders our two callers and nothing of the title's: a tier the title commits
/// after both have looked is the next frame's to find (module comment). Held only around those
/// reads and that write: no title call, wait or log line under it. [`frame`] takes it only when the
/// byte has to change ([`in_step`]); the reset's entry always does: were it to leave a byte that
/// fits alone, a frame already in its step with the old tier could still write over it.
static SYNC: Mutex<()> = Mutex::new(());

/// `LARP_RT_HIGH_FULL_REFLECTIONS`: on unless an off word.
fn high_full_wanted() -> bool {
    high_full_asked().unwrap_or(true)
}

/// The switch as it was set, read once.
fn high_full_asked() -> Option<bool> {
    static ASKED: std::sync::LazyLock<Option<bool>> =
        std::sync::LazyLock::new(|| larp_core::switch::asked("LARP_RT_HIGH_FULL_REFLECTIONS"));
    *ASKED
}

/// What the title's globals must be before anything is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Found {
    high: [i32; 3],
    ultra: [i32; 3],
    upscale: u8,
}

/// Why the globals are not the retail ones (`None` when they are).
fn not_retail(found: Found) -> Option<String> {
    if found.ultra != [0; 3] {
        return Some(format!(
            "Ultra's reflection size shifts are {:?}, not [0, 0, 0]",
            found.ultra
        ));
    }
    if found.high != [1; 3] {
        return Some(format!(
            "High's reflection size shifts are {:?}, not [1, 1, 1]",
            found.high
        ));
    }
    if found.upscale != 1 {
        return Some(format!(
            "the reflection upscale byte is {}, not 1",
            found.upscale
        ));
    }
    None
}

/// Whether `code` (an offset, a length) has the two functions of [`DRAWN`] as they are known.
fn drawn_known<'a>(code: impl Fn(usize, usize) -> &'a [u8]) -> bool {
    code(DRAWN[0], DRAWN_WIDTH_CODE.len()) == DRAWN_WIDTH_CODE && code(DRAWN[1], DRAWN_HEIGHT_CODE.len()) == DRAWN_HEIGHT_CODE
}

/// A dword of the title's. Read and written as an atomic: the title's own
/// code moves it whole, in one aligned instruction.
///
/// # Safety
/// `base` is the mapped title image of the retail build; `rva` is one of
/// its data globals above, a dword.
unsafe fn dword<'a>(base: usize, rva: usize) -> &'a AtomicI32 {
    // SAFETY: the caller's; the image stays mapped for the run and the globals are aligned.
    unsafe { AtomicI32::from_ptr((base + rva) as *mut i32) }
}

/// A byte of the title's, as [`dword`].
///
/// # Safety
/// As [`dword`], a byte.
unsafe fn byte<'a>(base: usize, rva: usize) -> &'a AtomicU8 {
    // SAFETY: the caller's; the image stays mapped for the run.
    unsafe { AtomicU8::from_ptr((base + rva) as *mut u8) }
}

/// The GI tier's name in the game's settings.
fn tier_name(tier: i32) -> &'static str {
    match tier {
        0 => "Low",
        1 => "Medium",
        2 => "High",
        3 => "Ultra",
        _ => "unknown",
    }
}

/// Sets the upscale byte for the live tier, and says in the log when the
/// tier is not the one it last saw (once at the first reset or frame, then
/// at each change of the GI setting).
///
/// # Safety
/// `base` is the mapped retail image whose globals [`install`] checked.
unsafe fn sync(base: usize) {
    // SAFETY: the caller's.
    let (gi_tier, upscale) = unsafe { (dword(base, GI_TIER), byte(base, SR_UPSCALE)) };
    let (tier, full) = serialized(
        || gi_tier.load(Relaxed),
        full_at,
        |full| {
            let value = u8::from(!full);
            if upscale.load(Relaxed) != value {
                upscale.store(value, Relaxed);
            }
        },
    );
    say_tier(tier, full);
}

/// Whether the upscale byte is the live tier's already, read without a lock:
/// what nearly every frame finds. Then there is nothing to write, so nothing
/// [`SYNC`] would have to order.
///
/// # Safety
/// As [`sync`].
unsafe fn in_step(base: usize) -> bool {
    // SAFETY: the caller's.
    let (gi_tier, upscale) = unsafe { (dword(base, GI_TIER), byte(base, SR_UPSCALE)) };
    let tier = gi_tier.load(Relaxed);
    let full = full_at(tier);
    if upscale.load(Relaxed) != u8::from(!full) {
        return false;
    }
    say_tier(tier, full);
    true
}

/// The log line of [`sync`] and [`in_step`], when `tier` is another one than the last.
fn say_tier(tier: i32, full: bool) {
    if LOGGED_TIER.load(Relaxed) != tier && LOGGED_TIER.swap(tier, Relaxed) != tier {
        let size = if full { "full" } else { "half" };
        tracing::info!(
            "RT reflection size: GI {} (tier {tier}): reflections at the {size} render size",
            tier_name(tier)
        );
    }
}

/// Under [`SYNC`]: the live tier (`read_tier`), whether its reflections are full size (`full_at`),
/// and the upscale byte written for it (`write`), as one step; the tier and that answer.
fn serialized(
    read_tier: impl FnOnce() -> i32,
    full_at: impl FnOnce(i32) -> bool,
    write: impl FnOnce(bool),
) -> (i32, bool) {
    let _held = SYNC.lock().unwrap_or_else(|e| e.into_inner());
    let tier = read_tier();
    let full = full_at(tier);
    write(full);
    (tier, full)
}

/// Whether the textures about to be made for `tier` are full size above the limit all the same:
/// Ultra's, which are the game's own.
fn ultra_at_risk(tier: i32, room: bool) -> bool {
    tier >= 3 && !room
}

/// Sets High's shifts and reports a change of size.
///
/// # Safety
/// As for [`sync`].
unsafe fn set_high(base: usize, full: bool) -> bool {
    for s in SHIFTS {
        // SAFETY: the caller's.
        unsafe { dword(base, HIGH_ROW + s) }.store(i32::from(!full), Relaxed);
    }
    HIGH_FULL.swap(full, Relaxed) != full
}

/// Only a reset that sizes textures on a limited card needs the drawn size.
///
/// # Safety
/// As [`sync`]. `context` gives this reset's argument and `known` must verify
/// both functions before they can be called.
unsafe fn size_high(base: usize, limit: bool, context: impl FnOnce() -> usize, known: impl FnOnce() -> bool) {
    // SAFETY: the caller's.
    if !limit || unsafe { byte(base, SR_MAKES) }.load(Relaxed) != 1 {
        return;
    }
    if !known() {
        // SAFETY: the checked High row can still take its retail shifts.
        unsafe { set_high(base, false) };
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!("RT reflection size: the drawn size functions changed, keeping High at half size (said once)");
        });
        return;
    }
    let context = context();
    let [width, height] = DRAWN.map(|at| {
        // SAFETY: the title's functions, checked above. The reset calls them next with
        // the same argument.
        let drawn: extern "C" fn(usize) -> i32 = unsafe { std::mem::transmute(base + at) };
        drawn(context)
    });
    let full = has_room(width, height);
    // SAFETY: the reset's own argument, which it reads the tier from next.
    let tier = unsafe { ((context + SR_TIER) as *const i32).read() };
    if ultra_at_risk(tier, full) {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                "RT reflection size: GI Ultra has full-size reflections by the game's own settings, and {width}x{height} drawn is more than 3440x1440: a Radeon RX 7900 XT was lost with full-size reflections at 3840x2160. If the card is lost here, choose GI High, which keeps the half size, or an upscaler"
            )
        });
    }
    // SAFETY: the caller's.
    if unsafe { set_high(base, full) } {
        if full {
            tracing::info!("RT reflection size: GI High at the full render size again: {width}x{height} drawn");
        } else {
            tracing::info!(
                "RT reflection size: GI High keeps the game's half size: {width}x{height} drawn is more than 3440x1440 on a Radeon RX 6000 or 7000 (LARP_RT_HIGH_FULL_REFLECTIONS=1 takes the full size)"
            );
        }
    }
}

unsafe extern "C" fn on_sr_reset(regs: *mut Regs) {
    let base = BASE.load(Relaxed);
    if base != 0 {
        // The card can become known after installation.
        let limit = limited(high_full_asked(), larp_gpu::host_is_windows_rx_6000_or_7000());
        let known = || drawn_known(|at, len| {
            // SAFETY: the retail image's mapped code.
            unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) }
        });
        // SAFETY: install checked the globals. The reset's argument is in rcx.
        unsafe { size_high(base, limit, || (*regs).rcx as usize, known) };
        // SAFETY: as above.
        unsafe { sync(base) };
    }
}

/// The title's render thread begins a frame: keeps the upscale byte with
/// the live tier. To be called there and nowhere else (module comment).
/// Nothing before [`install`] placed the hook.
pub fn frame() {
    let base = BASE.load(Relaxed);
    if base != 0 {
        // SAFETY: set by `install` after its checks.
        unsafe {
            if !in_step(base) {
                sync(base);
            }
        }
    }
}

/// Sets High's reflections to the full render size and hooks `SR_RESET`
/// when the image (BLAKE3 `blake3_hex` at `base`) is the retail build with
/// the globals and the hooked bytes as expected. One line in the log either
/// way; with the switch off or on another build nothing is read or written.
///
/// # Safety
/// `base` is the mapped title image; no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    match start(high_full_wanted(), blake3_hex) {
        Start::Off => {
            tracing::info!(
                "RT reflection size: off (LARP_RT_HIGH_FULL_REFLECTIONS=0): the game's own sizes at every tier, nothing changed"
            );
            return;
        }
        Start::OtherBuild => {
            tracing::info!(
                "RT reflection size: not for this game build (1.0.2.1 only), nothing changed"
            );
            return;
        }
        Start::Look => {}
    }
    let row = |at: usize| {
        // SAFETY: the retail image's data globals (the build was checked).
        SHIFTS.map(|s| unsafe { dword(base, at + s) }.load(Relaxed))
    };
    // SAFETY: as above.
    let found = Found {
        high: row(HIGH_ROW),
        ultra: row(ULTRA_ROW),
        upscale: unsafe { byte(base, SR_UPSCALE) }.load(Relaxed),
    };
    if let Some(why) = not_retail(found) {
        tracing::warn!("RT reflection size: left as the game has it: {why}");
        return;
    }
    // SAFETY: the title's mapped code, whole position-independent
    // instructions compared by `hook_entry` before it writes; no title
    // thread runs yet.
    if let Err(e) =
        unsafe { callhook::hook_entry(base + SR_RESET, &SR_RESET_PROLOGUE, on_sr_reset) }
    {
        tracing::warn!(
            "RT reflection size: left as the game has it: the reflection reset not hooked: {e}"
        );
        return;
    }
    for s in SHIFTS {
        // SAFETY: the retail image's data globals, checked above.
        unsafe { dword(base, HIGH_ROW + s) }.store(0, Relaxed);
    }
    BASE.store(base, Relaxed);
    tracing::info!(
        "RT reflection size: full render size at GI High and Ultra (LARP_RT_HIGH_FULL_REFLECTIONS=0 leaves the game's own sizes)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const RETAIL: Found = Found {
        high: [1, 1, 1],
        ultra: [0, 0, 0],
        upscale: 1,
    };

    /// The frame holds the serialization lock after reading High. While it is paused, the
    /// setting moves to Ultra and the reset starts. The reset must not enter its read/write step
    /// until the frame has finished with its old snapshot.
    #[test]
    fn a_stale_tier_read_never_lands_after_the_resets_write() {
        use std::sync::atomic::AtomicI32;
        use std::sync::{Arc, mpsc};
        use std::time::Duration;

        let tier = Arc::new(AtomicI32::new(2));
        let writes = Arc::new(Mutex::new(Vec::new()));
        let (read, seen) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let (frame_done, frame_result) = mpsc::channel();
        let frame = {
            let (tier, writes) = (tier.clone(), writes.clone());
            std::thread::spawn(move || {
                let result = serialized(
                    || {
                        let snapshot = tier.load(Relaxed);
                        read.send(()).unwrap();
                        wait.recv_timeout(Duration::from_secs(5)).unwrap();
                        snapshot
                    },
                    |t| t == 3,
                    |full| {
                        assert!(
                            matches!(SYNC.try_lock(), Err(std::sync::TryLockError::WouldBlock)),
                            "the frame must hold SYNC through its upscale write"
                        );
                        writes.lock().unwrap().push(("frame", full));
                    },
                );
                frame_done.send(result).unwrap();
            })
        };
        seen.recv_timeout(Duration::from_secs(5))
            .expect("frame must reach its paused tier read");
        tier.store(3, Relaxed);
        assert!(
            matches!(SYNC.try_lock(), Err(std::sync::TryLockError::WouldBlock)),
            "the frame must hold SYNC from its tier read through its upscale write"
        );
        let (started, attempting) = mpsc::channel();
        let (reset_done, reset_result) = mpsc::channel();
        let reset = {
            let (tier, writes) = (tier.clone(), writes.clone());
            std::thread::spawn(move || {
                started.send(()).unwrap();
                let result = serialized(
                    || tier.load(Relaxed),
                    |t| t == 3,
                    |full| writes.lock().unwrap().push(("reset", full)),
                );
                reset_done.send(result).unwrap();
            })
        };
        attempting
            .recv_timeout(Duration::from_secs(5))
            .expect("reset thread must start");
        resume.send(()).expect("frame must still be waiting");
        assert_eq!(
            frame_result
                .recv_timeout(Duration::from_secs(5))
                .expect("frame must make progress"),
            (2, false)
        );
        assert_eq!(
            reset_result
                .recv_timeout(Duration::from_secs(5))
                .expect("reset must make progress after frame"),
            (3, true)
        );
        frame.join().expect("frame thread must not panic");
        reset.join().expect("reset thread must not panic");
        assert_eq!(*writes.lock().unwrap(), [("frame", false), ("reset", true)]);
    }

    /// Runs `test` in a process of its own (the statics are the hook's).
    fn alone(test: impl FnOnce()) {
        const ALONE: &str = "TEST_REFLECTION_SIZE_CHILD";
        if std::env::var_os(ALONE).is_some() {
            return test();
        }
        let current = std::thread::current();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", current.name().expect("named libtest thread")])
            .env(ALONE, "1")
            .env_remove("LARP_RT_HIGH_FULL_REFLECTIONS")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("test result: ok. 1 passed"),
            "{stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// [`alone`], with the hook's image set to memory that holds the retail upscale byte.
    fn with_image(test: impl FnOnce(&AtomicI32, &AtomicU8)) {
        alone(|| {
            let mut image = vec![0u64; SR_UPSCALE / 8 + 1];
            let base = image.as_mut_ptr() as usize;
            // SAFETY: both lie in `image`, which outlives the test.
            let (tier, upscale) = unsafe { (dword(base, GI_TIER), byte(base, SR_UPSCALE)) };
            upscale.store(1, Relaxed);
            BASE.store(base, Relaxed);
            test(tier, upscale);
            BASE.store(0, Relaxed);
        });
    }

    fn reset() {
        // SAFETY: the registers are not looked at, and the image is `with_image`'s.
        unsafe { on_sr_reset(std::ptr::null_mut()) };
    }

    /// The byte is the tier's after each reset and at each frame's begin.
    #[test]
    fn resets_and_frames_keep_the_byte_with_the_tier() {
        with_image(|tier, upscale| {
            tier.store(1, Relaxed);
            std::thread::scope(|s| s.spawn(reset).join().unwrap());
            assert_eq!(upscale.load(Relaxed), 1);
            // High without any reset yet: the first frame's begin sets it.
            tier.store(2, Relaxed);
            frame();
            assert_eq!(upscale.load(Relaxed), 0);
            // Written back by the title: the next frame's begin.
            upscale.store(1, Relaxed);
            frame();
            assert_eq!(upscale.load(Relaxed), 0);
            // Down to Medium and up to Ultra, each with its reset, then a frame.
            for (to, byte) in [(1, 1), (3, 0)] {
                tier.store(to, Relaxed);
                reset();
                assert_eq!(upscale.load(Relaxed), byte, "tier {to}");
                frame();
                assert_eq!(upscale.load(Relaxed), byte, "tier {to}");
            }
        });
    }

    /// With [`SYNC`] held elsewhere a frame ends all the same while the byte fits the tier, and
    /// says a new tier in the log; when the byte does not fit, it waits for the lock and then
    /// writes. A reset waits for the lock in either case.
    #[test]
    fn a_frame_takes_the_lock_only_to_change_the_byte() {
        use std::sync::mpsc;
        use std::time::Duration;

        with_image(|tier, upscale| {
            let (call, calls) = mpsc::channel::<fn()>();
            let (ended, end) = mpsc::channel();
            let long = Duration::from_secs(5);
            let short = Duration::from_millis(100);
            std::thread::scope(|s| {
                s.spawn(move || {
                    for step in calls {
                        step();
                        ended.send(()).unwrap();
                    }
                });
                for (to, fits) in [(0, 1), (1, 1), (2, 0), (3, 0)] {
                    tier.store(to, Relaxed);
                    upscale.store(fits, Relaxed);
                    let held = SYNC.lock().unwrap();
                    call.send(frame).unwrap();
                    let without_the_lock = end.recv_timeout(long);
                    drop(held);
                    assert!(
                        without_the_lock.is_ok(),
                        "tier {to}: nothing to change, yet it waits for the lock"
                    );
                    assert_eq!(upscale.load(Relaxed), fits);
                    assert_eq!(
                        LOGGED_TIER.load(Relaxed),
                        to,
                        "a new tier is said with the byte unchanged"
                    );

                    for (step, byte) in [(frame as fn(), 1 - fits), (reset as fn(), fits)] {
                        upscale.store(byte, Relaxed);
                        let held = SYNC.lock().unwrap();
                        call.send(step).unwrap();
                        let without_the_lock = end.recv_timeout(short);
                        let meanwhile = upscale.load(Relaxed);
                        drop(held);
                        assert!(
                            without_the_lock.is_err(),
                            "tier {to}: it must wait for the lock"
                        );
                        assert_eq!(meanwhile, byte, "tier {to}");
                        end.recv_timeout(long).unwrap();
                        assert_eq!(upscale.load(Relaxed), fits, "tier {to}");
                    }
                }
                drop(call);
            });
        });
    }

    /// The title's resets are on another thread than its frames, and one may be entered before
    /// the setting it is for is there: the next frame finds the tier, after any number of resets.
    #[test]
    fn a_tier_that_comes_after_its_reset_on_another_thread_is_the_next_frames_to_find() {
        with_image(|tier, upscale| {
            tier.store(1, Relaxed);
            frame();
            for (to, byte) in [(2, 0), (1, 1), (3, 0), (0, 1)] {
                let before = upscale.load(Relaxed);
                std::thread::scope(|s| s.spawn(reset).join().unwrap());
                assert_eq!(upscale.load(Relaxed), before, "the reset still finds the old tier");
                tier.store(to, Relaxed);
                frame();
                assert_eq!(upscale.load(Relaxed), byte, "tier {to}");
                assert_eq!(LOGGED_TIER.load(Relaxed), to, "and the log says it");
            }
        });
    }

    #[test]
    fn only_a_radeon_6000_or_7000_not_asked_for_the_full_size_is_limited() {
        for asked in [None, Some(false), Some(true)] {
            assert!(!limited(asked, false), "{asked:?}");
        }
        assert!(limited(None, true));
        assert!(!limited(Some(true), true), "a player who asks for the full size gets it");
    }

    #[test]
    fn the_full_size_ends_above_3440x1440_drawn() {
        for (w, h) in [(1920, 1080), (2560, 1440), (3440, 1440), (2960, 1664), (3840, 1080)] {
            assert!(has_room(w, h), "{w}x{h}");
        }
        for (w, h) in [(3440, 1441), (3840, 1600), (3840, 2160), (5120, 1440), (7680, 4320), (65536, 65536)] {
            assert!(!has_room(w, h), "{w}x{h}");
        }
    }

    #[test]
    fn only_ultra_above_the_limit_is_told_of() {
        assert!(ultra_at_risk(3, false));
        assert!(!ultra_at_risk(3, true));
        assert!((0..3).all(|tier| !ultra_at_risk(tier, false)), "High is at the half size then");
    }

    #[test]
    fn another_function_for_the_drawn_size_is_seen() {
        let [mut width, mut height] = [DRAWN_WIDTH_CODE.to_vec(), DRAWN_HEIGHT_CODE.to_vec()];
        let known = |width: &[u8], height: &[u8]| {
            let (width, height) = (width.to_vec().leak(), height.to_vec().leak());
            drawn_known(|at, len| if at == DRAWN[0] { &width[..len] } else { &height[..len] })
        };
        assert!(known(&width, &height));
        height[12] ^= 4;
        assert!(!known(&width, &height));
        height[12] ^= 4;
        width[59] ^= 1;
        assert!(!known(&width, &height));
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn changed_drawn_code_only_affects_resets_that_need_the_limit() {
        alone(|| {
            let title = crate::testtitle::Title::new();
            let base = title.base;
            title.put(HIGH_ROW, [1u32; 0x40]);
            title.put(ULTRA_ROW, [0u32; 0x40]);
            title.put(SR_UPSCALE, 1u8);
            title.put(GI_TIER, 2i32);
            title.put(SR_MAKES, 1u8);
            title.put(SR_RESET, SR_RESET_PROLOGUE);
            title.put(DRAWN[0], [0u8; DRAWN_WIDTH_CODE.len()]);
            title.put(DRAWN[1], DRAWN_HEIGHT_CODE);
            // SAFETY: the image above has the retail globals and reset prologue.
            // Its changed width function must never be called.
            unsafe {
                install(RETAIL_BUILD, base);
                assert_eq!(BASE.load(Relaxed), base, "the reflection repair still installs");
                for (asked, radeon, half) in [(None, false, 0), (Some(true), true, 0), (None, true, 1)] {
                    let mut checked = false;
                    byte(base, SR_UPSCALE).store(1, Relaxed);
                    size_high(base, limited(asked, radeon), || panic!("unexpected call"), || {
                        checked = true;
                        drawn_known(|at, len| std::slice::from_raw_parts((base + at) as *const u8, len))
                    });
                    sync(base);
                    assert_eq!(checked, half == 1);
                    assert_eq!(SHIFTS.map(|s| dword(base, HIGH_ROW + s).load(Relaxed)), [half; 3]);
                    assert_eq!(byte(base, SR_UPSCALE).load(Relaxed), half as u8);
                }
            }
        });
    }

    /// The resets of a run on such a card: the size is what the title's functions say of the reset's
    /// own argument, the row and the byte follow it, and a reset that makes nothing changes neither.
    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn high_follows_what_each_reset_is_about_to_draw() {
        extern "C" fn width(context: usize) -> i32 {
            // SAFETY: the two numbers below.
            unsafe { (context as *const i32).read() }
        }
        extern "C" fn height(context: usize) -> i32 {
            // SAFETY: as above.
            unsafe { (context as *const i32).add(1).read() }
        }
        alone(|| {
            let title = crate::testtitle::Title::new();
            title.put_function(DRAWN[0], width as *const () as usize);
            title.put_function(DRAWN[1], height as *const () as usize);
            title.put(HIGH_ROW, [0u32; 0x40]);
            title.put(ULTRA_ROW, [0u32; 0x40]);
            title.put(GI_TIER, 2i32);
            title.put(SR_UPSCALE, 0u8);
            title.put(SR_MAKES, 1u8);
            let base = title.base;
            // SAFETY: laid out above.
            let (tier, upscale, makes) = unsafe { (dword(base, GI_TIER), byte(base, SR_UPSCALE), byte(base, SR_MAKES)) };
            // SAFETY: as above.
            let row = |at: usize| SHIFTS.map(|s| unsafe { dword(base, at + s) }.load(Relaxed));
            let reset = |drawn: [i32; 2]| {
                let mut context = [0i32; SR_TIER / 4 + 1];
                context[..2].copy_from_slice(&drawn);
                context[SR_TIER / 4] = tier.load(Relaxed);
                // SAFETY: laid out above.
                unsafe {
                    size_high(base, true, || context.as_ptr() as usize, || true);
                    sync(base);
                }
            };
            for (drawn, half) in [([2560, 1440], 0), ([3840, 2160], 1), ([3840, 2160], 1), ([2880, 1620], 0), ([5120, 2880], 1)] {
                reset(drawn);
                assert_eq!((row(HIGH_ROW), upscale.load(Relaxed)), ([half; 3], half as u8), "{drawn:?}");
                assert_eq!(row(ULTRA_ROW), [0; 3], "Ultra stays the game's");
            }
            // One that makes nothing: the textures are the old ones, so are the numbers.
            makes.store(0, Relaxed);
            reset([1920, 1080]);
            assert_eq!((row(HIGH_ROW), upscale.load(Relaxed)), ([1; 3], 1));
            makes.store(1, Relaxed);
            // Ultra over the same size is the full one, Medium the half one.
            for (to, byte) in [(3, 0), (1, 1)] {
                tier.store(to, Relaxed);
                reset([5120, 2880]);
                assert_eq!(upscale.load(Relaxed), byte, "tier {to}");
            }
        });
    }

    #[test]
    fn high_and_ultra_are_the_full_size_tiers() {
        // Tiers 0 Low, 1 Medium, 2 High, 3 Ultra.
        assert_eq!(
            (0..=3).map(full_at).collect::<Vec<_>>(),
            [false, false, true, true]
        );
    }

    /// The switch at off is the game's own path, on the retail build too: it is decided
    /// before the build is compared and before anything of the image is read, so no global
    /// is changed and the reset is not hooked, and [`frame`] finds no image to keep in step.
    #[test]
    fn the_off_switch_leaves_the_image_alone() {
        assert_eq!(start(false, RETAIL_BUILD), Start::Off);
        assert_eq!(start(false, "another build"), Start::Off);
        assert_eq!(start(true, "another build"), Start::OtherBuild);
        assert_eq!(start(true, RETAIL_BUILD), Start::Look);
        assert_eq!(start(true, &RETAIL_BUILD.to_ascii_uppercase()), Start::Look);
        assert_eq!(BASE.load(Relaxed), 0, "nothing in a test places the hook");
        frame();
    }

    #[test]
    fn only_the_retail_globals_are_changed() {
        assert_eq!(not_retail(RETAIL), None);
        let high_set = Found {
            high: [0, 0, 0],
            ..RETAIL
        };
        assert!(
            not_retail(high_set).is_some_and(|w| w.contains("High's")),
            "{:?}",
            not_retail(high_set)
        );
        let one_off = Found {
            high: [1, 0, 1],
            ..RETAIL
        };
        assert!(
            not_retail(one_off).is_some_and(|w| w.contains("High's")),
            "{:?}",
            not_retail(one_off)
        );
        let ultra_moved = Found {
            ultra: [1, 1, 1],
            ..RETAIL
        };
        assert!(
            not_retail(ultra_moved).is_some_and(|w| w.contains("Ultra's")),
            "{:?}",
            not_retail(ultra_moved)
        );
        let upscale_off = Found {
            upscale: 0,
            ..RETAIL
        };
        assert!(
            not_retail(upscale_off).is_some_and(|w| w.contains("upscale")),
            "{:?}",
            not_retail(upscale_off)
        );
    }
}
