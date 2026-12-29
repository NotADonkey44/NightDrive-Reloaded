//! The reflections' second list of tiles after a change of the global
//! illumination setting, build 1.0.2.1 only: off with
//! `LARP_REFLECTION_TILE_LISTS=0`.
//!
//! **What goes wrong.** For each of three layers the title keeps two lists of
//! the screen's tiles: one for the reflections at the render size, one for
//! those at the size of the setting. Where the setting is the render size
//! already, one list is enough, and the title puts the first one's buffer and
//! view into the second one's places as well ([`SHARING`]). They stay there. At
//! the next setting below, each list is made anew over the object its place
//! holds, and that is the same object twice: either both lists are one buffer
//! from then on, each written over the other, or an object given back already
//! is given back again. Consoles never change the setting while the game runs.
//! With the reflections at the full size at High too
//! (`crate::reflection_size`), it is every way down from High or Ultra.
//!
//! **What this does.** Just before the title makes them ([`CALL`]), a place of
//! the second list that holds the first one's object gets back what it held
//! before the title put that there, or nothing, as at a fresh start. The title
//! does the rest itself. A call on which it makes nothing ([`MAKES`]) leaves
//! the places as they are: the lists are still shared then.
//!
//! The fault and its repair are man4red's (VODKA 0.9.0, `reflection_tiles`),
//! kept on by Darner and Hustler.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use larp_loader::callhook::Regs;
use larp_loader::HookSet;

const RETAIL_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const SWITCH: &str = "LARP_REFLECTION_TILE_LISTS";

/// The only call of the function that makes the reflections' textures and
/// buffers, and that function.
const CALL: usize = 0x5c8_312c;
const MAKER: usize = 0x1ee_a9e0;
/// `call ; mov rcx, rax ; call MAKER ; mov byte [rip + ..], 1`: its one
/// argument comes from the call before, and nothing is given back to anyone.
const AROUND: usize = 0x5c8_3124;
const AROUND_CODE: [u8; 20] = [
    0xE8, 0x87, 0x90, 0x3C, 0xFF, 0x48, 0x89, 0xC1, 0xE8, 0xAF, 0x78, 0x26, 0xFC, 0xC6, 0x05, 0x00, 0xAF, 0xEC, 0x00, 0x01,
];
/// `cmp byte [rip + ..], 1 ; je`: the function makes them only while this
/// byte is 1.
const MAKES: usize = 0x876_e10c;
const ASKS: usize = 0x1ee_aa0b;
const ASKS_CODE: [u8; 8] = [0x80, 0x3D, 0xFA, 0x36, 0x88, 0x06, 0x01, 0x74];

const LAYERS: usize = 3;
/// The first list's places and the second's, one for each layer: the buffers,
/// then the views.
const PLACES: [(usize, usize); 2] = [(0x876_e680, 0x876_e640), (0x876_e6a0, 0x876_e660)];
/// Where the title shares them, for the layer whose offset is in `r13`: the
/// first list's buffer into the second one's place, then the view.
const SHARING: usize = 0x1ee_ce61;
const SHARING_CODE: [u8; 58] = [
    0x48, 0x8D, 0x05, 0x18, 0x18, 0x88, 0x06, // lea rax, [buffers of the first]
    0x48, 0x8D, 0x0D, 0xD1, 0x17, 0x88, 0x06, // lea rcx, [buffers of the second]
    0x48, 0x8D, 0x35, 0xEA, 0x17, 0x88, 0x06, // lea rsi, [views of the second]
    0x48, 0xBB, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, // mov rbx, ..
    0x49, 0x8B, 0x44, 0x05, 0x00, 0x49, 0x89, 0x44, 0x0D, 0x00, // [rcx + r13] = [rax + r13]
    0x48, 0x8D, 0x05, 0x0F, 0x18, 0x88, 0x06, // lea rax, [views of the first]
    0x49, 0x8B, 0x44, 0x05, 0x00, 0x49, 0x89, 0x44, 0x35, 0x00, // [rsi + r13] = [rax + r13]
];

type Layers = [AtomicUsize; LAYERS];

/// The mapped title image, 0 until [`place`] is through.
static BASE: AtomicUsize = AtomicUsize::new(0);
/// What the second list's places held of their own when last seen: its
/// buffers, then its views.
static OWN: [Layers; 2] = [const { [const { AtomicUsize::new(0) }; LAYERS] }; 2];

/// What [`install`] does, from the switch and the build alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    /// `LARP_REFLECTION_TILE_LISTS=0`: the title's own way.
    Off,
    /// Not the build the places are for.
    OtherBuild,
    Hook,
}

fn start(asked: Option<bool>, blake3_hex: &str) -> Start {
    if asked == Some(false) {
        Start::Off
    } else if !blake3_hex.eq_ignore_ascii_case(RETAIL_BUILD) {
        Start::OtherBuild
    } else {
        Start::Hook
    }
}

/// Gives each place of `second` that holds the object of the same place of
/// `first` what is in `own`, and keeps in `own` what the others hold. How many
/// were shared.
fn take_apart(first: &Layers, second: &Layers, own: &Layers) -> usize {
    let mut shared = 0;
    for ((first, second), own) in first.iter().zip(second).zip(own) {
        let object = second.load(Relaxed);
        if object != 0 && object == first.load(Relaxed) {
            second.store(own.load(Relaxed), Relaxed);
            shared += 1;
        } else {
            own.store(object, Relaxed);
        }
    }
    shared
}

/// Before the title's function that makes them, on its thread.
unsafe extern "C" fn before_maker(_regs: *mut Regs) {
    let base = BASE.load(Relaxed);
    if base == 0 {
        return;
    }
    // SAFETY: a byte of the title's data, which the function reads next.
    if unsafe { std::ptr::read_volatile((base + MAKES) as *const u8) } != 1 {
        return;
    }
    // SAFETY: aligned pointers of the title's data, a layer each, side by
    // side; only the function about to run writes them, on this thread.
    let places = |at: usize| unsafe { &*((base + at) as *const Layers) };
    let shared: usize =
        PLACES.iter().zip(&OWN).map(|(&(first, second), own)| take_apart(places(first), places(second), own)).sum();
    if shared != 0 {
        tracing::info!("reflections: the second list of tiles has its own buffers again ({shared} places held the first one's)");
    }
}

/// Hooks the call when the image (BLAKE3 `blake3_hex`, `size` bytes at
/// `base`) is the retail build and all of the code named above is as expected;
/// one line in the log either way.
///
/// # Safety
/// `[base, base + size)` is the mapped title image; no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize, size: usize) {
    match start(larp_core::switch::asked(SWITCH), blake3_hex) {
        Start::Off => tracing::info!("reflections: the second list of tiles is left as the game has it ({SWITCH}=0)"),
        Start::OtherBuild => tracing::info!("reflections: the lists of tiles are not known in this build (1.0.2.1 only), nothing changed"),
        // SAFETY: the retail image, by its hash; no title thread runs yet.
        Start::Hook => match unsafe { place(base, size) } {
            Ok(()) => tracing::info!("reflections: the second list of tiles keeps its own buffers over a change of the setting"),
            Err(e) => tracing::warn!("reflections: the lists of tiles are left as the game has them: {e}"),
        },
    }
}

/// # Safety
/// `[base, base + size)` is mapped memory whose code no thread executes; if it
/// holds what is expected below, it is the title's code there.
unsafe fn place(base: usize, size: usize) -> Result<(), String> {
    let mut set = HookSet::new();
    set.expect("the call that makes the reflections' lists", AROUND, &AROUND_CODE);
    set.expect("the reflections' question whether to make them", ASKS, &ASKS_CODE);
    set.expect("the reflections' shared lists of tiles", SHARING, &SHARING_CODE);
    set.within("the reflections' byte", MAKES, 1);
    for (first, second) in PLACES {
        set.within("the first list's places", first, size_of::<Layers>());
        set.within("the second list's places", second, size_of::<Layers>());
    }
    // SAFETY: as this function's contract.
    unsafe { set.check(base, size) }.map_err(|e| e.to_string())?;
    // SAFETY: the call compared above, in code no thread runs.
    unsafe { larp_loader::callhook::redirect_call(base + CALL, base + MAKER, before_maker) }.map_err(|e| e.to_string())?;
    BASE.store(base, Relaxed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layers(of: [usize; LAYERS]) -> Layers {
        of.map(AtomicUsize::new)
    }

    fn values(of: &Layers) -> [usize; LAYERS] {
        of.each_ref().map(|v| v.load(Relaxed))
    }

    #[test]
    fn on_for_the_retail_build_unless_an_off_word() {
        assert_eq!(start(None, RETAIL_BUILD), Start::Hook);
        assert_eq!(start(Some(true), &RETAIL_BUILD.to_ascii_uppercase()), Start::Hook);
        assert_eq!(start(Some(false), RETAIL_BUILD), Start::Off);
        assert_eq!(start(None, "00"), Start::OtherBuild);
    }

    /// The offsets above are the ones the title's own code names.
    #[test]
    fn the_code_names_the_places() {
        let named = |at: usize, code: &[u8], end: usize, way: usize| {
            let way = i32::from_le_bytes(code[way..way + 4].try_into().unwrap());
            (at + end).wrapping_add_signed(way as isize)
        };
        assert_eq!(named(SHARING, &SHARING_CODE, 7, 3), PLACES[0].0);
        assert_eq!(named(SHARING, &SHARING_CODE, 14, 10), PLACES[0].1);
        assert_eq!(named(SHARING, &SHARING_CODE, 21, 17), PLACES[1].1);
        assert_eq!(named(SHARING, &SHARING_CODE, 48, 44), PLACES[1].0);
        assert_eq!(named(ASKS, &ASKS_CODE, 7, 2), MAKES);
        let call = CALL - AROUND;
        assert_eq!(AROUND_CODE[call], 0xE8);
        assert_eq!(named(AROUND, &AROUND_CODE, call + 5, call + 1), MAKER);
    }

    #[test]
    fn only_a_shared_place_changes() {
        let (first, second, own) = (layers([1, 2, 0]), layers([1, 20, 0]), layers([10, 11, 12]));
        assert_eq!(take_apart(&first, &second, &own), 1);
        assert_eq!(values(&second), [10, 20, 0]);
        assert_eq!(values(&own), [10, 20, 0], "what is not shared is the second list's own, nothing too");
        assert_eq!(values(&first), [1, 2, 0]);
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    mod title {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

        use super::*;
        use crate::testtitle::{Title, test_lock};

        const SIZE: usize = 0x0ac0_0000;

        /// The image [`maker`] works on, whether the setting is the full size, whether the
        /// title makes a buffer in the object that is there or gives that back
        /// and makes another, and the objects that were given back.
        static IMAGE: AtomicUsize = AtomicUsize::new(0);
        static FULL: AtomicBool = AtomicBool::new(false);
        static IN_PLACE: AtomicBool = AtomicBool::new(false);
        static NEXT: AtomicUsize = AtomicUsize::new(0x100);
        static BACK: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

        /// The title's own function, as far as its lists go.
        extern "C" fn maker(context: usize) {
            assert_eq!(context, 0x77, "the argument is the one the title gave");
            let base = IMAGE.load(SeqCst);
            // SAFETY: laid out by `title`.
            if unsafe { *((base + MAKES) as *const u8) } != 1 {
                return;
            }
            let make = |place: &AtomicUsize| {
                let there = place.load(Relaxed);
                if there == 0 || !IN_PLACE.load(SeqCst) {
                    if there != 0 {
                        BACK.lock().unwrap().push(there);
                    }
                    place.store(NEXT.fetch_add(0x10, SeqCst), Relaxed);
                }
            };
            for layer in 0..LAYERS {
                for (first, second) in PLACES {
                    // SAFETY: laid out by `title`.
                    let [first, second] = [first, second].map(|at| unsafe { &(*((base + at) as *const Layers))[layer] });
                    make(first);
                    if FULL.load(SeqCst) { second.store(first.load(Relaxed), Relaxed) } else { make(second) }
                }
            }
        }

        extern "C" fn context() -> usize {
            0x77
        }

        fn title(in_place: bool) -> Title {
            let title = Title::new();
            // sub rsp, 0x28 ; the title's code ; add rsp, 0x28 ; ret
            title.put(AROUND - 4, [0x48u8, 0x83, 0xEC, 0x28]);
            title.put(AROUND, AROUND_CODE);
            title.put(AROUND + AROUND_CODE.len(), [0x48u8, 0x83, 0xC4, 0x28, 0xC3]);
            title.put_function(0x504_c1b0, context as *const () as usize);
            // The byte the title sets behind the call.
            title.put(0x6b4_e038, 0u8);
            title.put_function(MAKER, maker as *const () as usize);
            title.put(ASKS, ASKS_CODE);
            title.put(SHARING, SHARING_CODE);
            title.put(MAKES, 1u8);
            for (first, second) in PLACES {
                title.put(first, [0usize; LAYERS]);
                title.put(second, [0usize; LAYERS]);
            }
            IMAGE.store(title.base, SeqCst);
            IN_PLACE.store(in_place, SeqCst);
            BACK.lock().unwrap().clear();
            BASE.store(0, SeqCst);
            for own in OWN.iter().flatten() {
                own.store(0, SeqCst);
            }
            title
        }

        /// The title makes its reflections for a setting: at the full size or not.
        fn set(title: &Title, full: bool) {
            FULL.store(full, SeqCst);
            // SAFETY: the function `title` laid out.
            let run: extern "C" fn() = unsafe { std::mem::transmute(title.base + AROUND - 4) };
            run();
            // SAFETY: laid out by `title`.
            assert_eq!(unsafe { *((title.base + 0x6b4_e038) as *const u8) }, 1, "the title's code goes on behind the call");
        }

        /// The first list's objects and the second's, buffers and views.
        fn lists(title: &Title) -> [Vec<usize>; 2] {
            let read = |at: usize| {
                // SAFETY: laid out by `title`.
                values(unsafe { &*((title.base + at) as *const Layers) })
            };
            [PLACES.map(|p| read(p.0)).concat(), PLACES.map(|p| read(p.1)).concat()]
        }

        fn apart(title: &Title) -> bool {
            let [first, second] = lists(title);
            first.iter().chain(&second).all(|&o| o != 0) && first.iter().all(|o| !second.contains(o))
        }

        fn given_back_twice() -> bool {
            let mut back = BACK.lock().unwrap().clone();
            let all = back.len();
            back.sort_unstable();
            back.dedup();
            back.len() != all
        }

        #[test]
        fn the_titles_own_lists_become_one_or_are_given_back_twice() {
            let _held = test_lock();
            let one = title(true);
            set(&one, true);
            set(&one, false);
            let [first, second] = lists(&one);
            assert_eq!(first, second, "both lists are one buffer");
            let twice = title(false);
            set(&twice, true);
            set(&twice, false);
            assert!(given_back_twice());
        }

        #[test]
        fn each_list_has_its_own_after_the_full_size() {
            let _held = test_lock();
            for in_place in [true, false] {
                // A start at the full size, and one below it.
                for first_setting in [true, false] {
                    let title = title(in_place);
                    // SAFETY: laid out above; nothing runs it now.
                    unsafe { place(title.base, SIZE) }.unwrap();
                    let mut seen = Vec::new();
                    for full in [first_setting, true, false, false, true, true, false, true, false] {
                        set(&title, full);
                        let [first, second] = lists(&title);
                        if full {
                            assert_eq!(first, second, "at the full size the title shares them");
                        } else {
                            assert!(apart(&title), "{first:x?} {second:x?}");
                            seen.push(second);
                        }
                        assert!(!given_back_twice());
                    }
                    if in_place {
                        assert!(seen.windows(2).all(|w| w[0] == w[1]), "the same buffers each time, none lost: {seen:x?}");
                    }
                }
            }
        }

        #[test]
        fn a_call_that_makes_nothing_leaves_them_shared() {
            let _held = test_lock();
            let title = title(true);
            // SAFETY: laid out above; nothing runs it now.
            unsafe { place(title.base, SIZE) }.unwrap();
            set(&title, false);
            set(&title, true);
            let shared = lists(&title);
            title.put(MAKES, 0u8);
            set(&title, true);
            assert_eq!(lists(&title), shared);
            title.put(MAKES, 1u8);
            set(&title, false);
            assert!(apart(&title));
        }

        #[test]
        fn anything_unexpected_leaves_the_title_as_it_is() {
            let _held = test_lock();
            let changes: [fn(&Title); 4] = [
                |t| t.put(CALL + 1, 0xB0u8),
                |t| t.put(ASKS + 6, 0u8),
                |t| t.put(SHARING + 3, 0x20u8),
                |t| t.put(SHARING + SHARING_CODE.len() - 1, 8u8),
            ];
            for change in changes {
                let title = title(true);
                change(&title);
                // SAFETY: laid out by `title`.
                let call = || unsafe { std::ptr::read((title.base + CALL) as *const [u8; 5]) };
                let before = call();
                // SAFETY: laid out above; nothing runs it.
                assert!(unsafe { place(title.base, SIZE) }.is_err());
                assert_eq!(call(), before);
                assert_eq!(BASE.load(Relaxed), 0);
            }
        }
    }
}
