//! The title's warm colour filter, as strong as asked (the settings'
//! `color_filter` row), build 1.0.2.1 only.
//!
//! Each frame the title mixes the weather's and the place's values into one
//! array (`crate::screenfx` reads it too), and one function of its takes two
//! of them, the colour temperature's target and tint, for the picture. While
//! a byte of its is set it eases towards them, otherwise it takes them as
//! they are, and each way reads them with code of its own.
//!
//! Those reads get a stub that does the same load and multiplies the value
//! in the register it was loaded into. The array is never written and no
//! return is ours, so another reader of the array, on this thread or any
//! other, has the title's own values, and a call that never returns leaves
//! nothing behind. 0 is neutral for both values. At 100% they are multiplied
//! by 1, which gives the same number.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use larp_loader::HookSet;

use crate::screenfx::VALUES;

/// The first 16 hex digits of build 1.0.2.1's BLAKE3 hash.
const BUILD_1_0_2_1: &str = "b99f876b74d4a77f";

/// The two values' places in the array: the title's table of variables
/// (`crate::screenfx`) has their names at these indices.
const TARGET: usize = VALUES + 4 * 1137;
const TINT: usize = VALUES + 4 * 1139;

/// Easing: `vinsertps xmm1, xmm1, [TINT], 0x10`. The instructions before it
/// loaded the target into the first lane, and only the first two are used.
const EASED: (usize, [u8; 10]) = (0x0049_6d32, [0xc4, 0xe3, 0x71, 0x21, 0x0d, 0xd0, 0x31, 0x6b, 0x0a, 0x10]);
/// Otherwise: `vmovss xmm0, [TARGET]` and `vmovss xmm0, [TINT]`.
const TARGET_AS_IS: (usize, [u8; 8]) = (0x0049_6e5e, [0xc5, 0xfa, 0x10, 0x05, 0x9e, 0x30, 0x6b, 0x0a]);
const TINT_AS_IS: (usize, [u8; 8]) = (0x0049_6e6e, [0xc5, 0xfa, 0x10, 0x05, 0x96, 0x30, 0x6b, 0x0a]);

/// All of the title's filter, in percent: the default.
const ALL: f32 = 100.0;

/// What the stubs multiply by, as `f32` bits: the share in the lanes of the
/// target and the tint, and 1 in the two nobody uses.
#[repr(C, align(16))]
struct Shares([AtomicU32; 4]);

impl Shares {
    const fn new() -> Self {
        Self([const { AtomicU32::new(1.0f32.to_bits()) }; 4])
    }

    fn set(&self, share: f32) {
        for lane in &self.0[..2] {
            lane.store(share.to_bits(), Ordering::Relaxed);
        }
    }
}

static SHARES: Shares = Shares::new();
/// How much of the filter is asked for, in percent, as `f32` bits.
static PERCENT: AtomicU32 = AtomicU32::new(ALL.to_bits());
/// Every read has its stub.
static PLACED: AtomicBool = AtomicBool::new(false);

fn asked() -> f32 {
    f32::from_bits(PERCENT.load(Ordering::SeqCst))
}

/// The option's value in percent; `None` is the title's own look.
pub fn set(percent: Option<f64>) {
    let percent = percent.filter(|p| p.is_finite()).map_or(ALL, |p| p.clamp(0.0, 100.0) as f32);
    PERCENT.store(percent.to_bits(), Ordering::SeqCst);
    hand_over();
}

/// The share stays 1 until every read has its stub: never one value alone.
fn hand_over() {
    if PLACED.load(Ordering::SeqCst) {
        SHARES.set(asked() / ALL);
    }
}

/// The menu's line for the row; empty while it works or has nothing to do.
pub fn status() -> String {
    if PLACED.load(Ordering::SeqCst) || asked() == ALL { String::new() } else { "not active on this build".to_owned() }
}

/// `load`, the title's with `[rax]` in place of its address, from `value`,
/// then `multiply` with `[rax]` for the shares. Only `rax` is borrowed, and
/// no flag changes.
fn stub(value: usize, load: &[u8], shares: &Shares, multiply: &[u8]) -> Vec<u8> {
    let mut code = vec![0x50, 0x48, 0xb8]; // push rax; mov rax, value
    code.extend(value.to_le_bytes());
    code.extend(load);
    code.extend([0x48, 0xb8]); // mov rax, shares
    code.extend(std::ptr::from_ref(shares).addr().to_le_bytes());
    code.extend(multiply);
    code.extend([0x58, 0xc3]); // pop rax; ret
    code
}

/// The three reads of an image at `base`, multiplied by `shares`.
fn reads(base: usize, shares: &'static Shares) -> HookSet {
    let mut set = HookSet::new();
    set.within("the color filter's values", TARGET, TINT + 4 - TARGET);
    // vinsertps xmm1, xmm1, [rax], 0x10; vmulps xmm1, xmm1, [rax]
    let eased = stub(base + TINT, &[0xc4, 0xe3, 0x71, 0x21, 0x08, 0x10], shares, &[0xc5, 0xf0, 0x59, 0x08]);
    set.stub("the color filter while it eases", EASED.0, &EASED.1, &eased);
    for (what, (at, old), value) in [
        ("the color filter's target", TARGET_AS_IS, TARGET),
        ("the color filter's tint", TINT_AS_IS, TINT),
    ] {
        // vmovss xmm0, [rax]; vmulss xmm0, xmm0, [rax]
        let code = stub(base + value, &[0xc5, 0xfa, 0x10, 0x00], shares, &[0xc5, 0xfa, 0x59, 0x00]);
        set.stub(what, at, &old, &code);
    }
    set
}

/// Gives the reads of the colour temperature their stubs, all or none, if
/// the image is build 1.0.2.1 (`blake3_hex`).
///
/// # Safety
/// `[base, base + size)` is the mapped title image and no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize, size: usize) {
    if !blake3_hex.to_ascii_lowercase().starts_with(BUILD_1_0_2_1) {
        tracing::warn!("color filter: not for this build, the option does nothing");
        return;
    }
    // SAFETY: the image, with no thread in it, by contract. The bytes are
    // compared first; in this build no branch enters the three instructions
    // but at their first byte, and what each stub leaves is what the
    // instruction leaves, times the share.
    match unsafe { reads(base, &SHARES).place(base, size) } {
        Ok(_) => {
            PLACED.store(true, Ordering::SeqCst);
            hand_over();
            tracing::info!("color filter: hook installed (F10: color filter)");
        }
        // Also where a stub could not be taken out again: it multiplies by 1.
        Err(e) => tracing::warn!(error = %e, "color filter: not hooked, the option does nothing"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };

    const SIZE: usize = TINT + 0x1000;
    /// `vmovups xmm1, [TARGET]`, the title's own load ahead of [`EASED`], and
    /// a jump over the instructions between the two.
    const EASED_START: (usize, [u8; 10]) = (0x0049_6d02, [0xc5, 0xf8, 0x10, 0x0d, 0xfa, 0x31, 0x6b, 0x0a, 0xeb, 0x26]);

    /// The title's image with nothing in it but the reads and the values, at their own places.
    struct Image(usize);

    impl Image {
        fn new() -> Self {
            // SAFETY: a fresh range, of which two parts are made usable.
            let base = unsafe {
                let base = VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_NOACCESS) as usize;
                assert_ne!(base, 0);
                assert!(!VirtualAlloc((base + EASED.0) as _, 0x200, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
                assert!(!VirtualAlloc((base + TARGET) as _, 16, MEM_COMMIT, PAGE_READWRITE).is_null());
                base
            };
            let image = Self(base);
            image.put(EASED_START.0, &EASED_START.1);
            image.put(EASED.0, &EASED.1);
            image.put(EASED.0 + EASED.1.len(), &[0xc5, 0xf8, 0x11, 0x09, 0xc3]); // vmovups [rcx], xmm1; ret
            for (at, old) in [TARGET_AS_IS, TINT_AS_IS] {
                image.put(at, &old);
                image.put(at + old.len(), &[0xc5, 0xf8, 0x11, 0x01, 0xc3]); // vmovups [rcx], xmm0; ret
            }
            image
        }

        fn put(&self, at: usize, bytes: &[u8]) {
            // SAFETY: usable memory of the test's own; nobody runs it now.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), (self.0 + at) as *mut u8, bytes.len()) };
        }

        /// The array from the target on: target, its easing, tint, its easing.
        fn values(&self, values: [f32; 4]) {
            self.put(TARGET, &values.map(f32::to_le_bytes).concat());
        }

        fn array(&self) -> [u32; 4] {
            // SAFETY: the four values, written by `values`.
            unsafe { ((self.0 + TARGET) as *const [u32; 4]).read_unaligned() }
        }

        /// The register's lanes after the code at `at`.
        fn run(&self, at: usize) -> [u32; 4] {
            let mut lanes = [0u32; 4];
            // SAFETY: one of `new`'s pieces, which writes the 16 bytes at rcx
            // and returns, and changes rax, xmm0 and xmm1 at most.
            unsafe { std::mem::transmute::<usize, extern "system" fn(*mut [u32; 4])>(self.0 + at)(&mut lanes) };
            lanes
        }

        /// Target and tint as both ways of the title have them.
        fn taken(&self) -> [[u32; 2]; 2] {
            let eased = self.run(EASED_START.0);
            [[eased[0], eased[1]], [self.run(TARGET_AS_IS.0)[0], self.run(TINT_AS_IS.0)[0]]]
        }
    }

    impl Drop for Image {
        fn drop(&mut self) {
            // SAFETY: the test's own range; none of its code runs again.
            unsafe { VirtualFree(self.0 as _, 0, MEM_RELEASE) };
        }
    }

    fn placed(image: &Image) -> &'static Shares {
        let shares: &'static Shares = Box::leak(Box::new(Shares::new()));
        // SAFETY: the test's image, in which nothing runs.
        let _placed = unsafe { reads(image.0, shares).place(image.0, SIZE) }.expect("the three reads");
        shares
    }

    #[test]
    fn both_ways_take_the_share_and_the_array_keeps_the_titles_values() {
        let image = Image::new();
        let title = [-8.0f32, 0.25, 2.0, 0.75];
        image.values(title);
        let shares = placed(&image);
        for (share, target, tint) in [(1.0f32, -8.0f32, 2.0f32), (0.5, -4.0, 1.0), (0.25, -2.0, 0.5), (1.0, -8.0, 2.0)] {
            shares.set(share);
            assert_eq!(image.taken(), [[target.to_bits(), tint.to_bits()]; 2], "{share}");
            assert_eq!(image.array(), title.map(f32::to_bits), "{share}");
        }
        shares.set(0.0);
        assert_eq!(image.taken().map(|way| way.map(f32::from_bits)), [[0.0, 0.0]; 2]);
    }

    #[test]
    fn at_full_strength_every_lane_is_what_the_titles_own_code_leaves() {
        for values in [[-8.0f32, 0.25, 2.0, 0.75], [f32::INFINITY, 1.0, -0.0, 3.0], [f32::MIN_POSITIVE, -1.0, f32::MAX, 0.1]] {
            let image = Image::new();
            image.values(values);
            let ways = [EASED_START.0, TARGET_AS_IS.0, TINT_AS_IS.0];
            let own = ways.map(|at| image.run(at));
            placed(&image);
            assert_eq!(ways.map(|at| image.run(at)), own, "{values:?}");
        }
    }

    /// A call left halfway, and another beside it: neither changes what the next one reads.
    #[test]
    fn a_read_left_halfway_changes_nothing_for_the_next() {
        let image = Image::new();
        image.values([-8.0, 0.25, 2.0, 0.75]);
        let shares = placed(&image);
        shares.set(0.5);
        for _ in 0..3 {
            assert_eq!(f32::from_bits(image.run(TARGET_AS_IS.0)[0]), -4.0);
            assert_eq!(image.taken(), [[(-4.0f32).to_bits(), 1.0f32.to_bits()]; 2]);
        }
        shares.set(1.0);
        assert_eq!(f32::from_bits(image.run(TINT_AS_IS.0)[0]), 2.0);
    }

    #[test]
    fn one_unknown_read_leaves_all_three_as_they_were() {
        let image = Image::new();
        image.values([-8.0, 0.25, 2.0, 0.75]);
        image.put(TINT_AS_IS.0 + 4, &[0x92]); // the value before it
        let own = image.run(EASED_START.0);
        let shares: &'static Shares = Box::leak(Box::new(Shares::new()));
        // SAFETY: the test's image, in which nothing runs.
        assert!(unsafe { reads(image.0, shares).place(image.0, SIZE) }.is_err());
        shares.set(0.5);
        assert_eq!(image.run(EASED_START.0), own);
        assert_eq!(f32::from_bits(image.run(TARGET_AS_IS.0)[0]), -8.0);
    }

    /// The test's process has no title: what is asked for waits, and the row says so.
    #[test]
    fn without_the_stubs_the_share_stays_whole_and_the_menu_says_so() {
        // SAFETY: another build is turned away before the image is read.
        unsafe { install("0123", 0, 0) };
        for (percent, line) in
            [(Some(40.0), "not active on this build"), (Some(-5.0), "not active on this build"), (Some(f64::NAN), ""), (Some(100.0), ""), (None, "")]
        {
            set(percent);
            assert_eq!(status(), line, "{percent:?}");
            assert!(SHARES.0.iter().all(|lane| lane.load(Ordering::Relaxed) == 1.0f32.to_bits()));
        }
    }
}
