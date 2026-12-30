//! Keeps the title's exposure adaptation continuous while the phone is open.

use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use larp_game::{hooks::hooks, phone_exposure as site};

static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);
/// Both replacements are in. While it is false, the set function asks for the
/// reset the title's own asks for, so in place alone it changes nothing.
static PAIRED: AtomicBool = AtomicBool::new(false);

type Resolve = unsafe extern "system" fn(*const u8, u32) -> i32;
type Request = unsafe extern "system" fn(u32);

#[repr(C, packed)]
struct Modifier {
    index: i32,
    strength: f32,
}

const _: () = assert!(std::mem::size_of::<Modifier>() == 8);
const _: () = assert!(std::mem::offset_of!(Modifier, index) == 0);
const _: () = assert!(std::mem::offset_of!(Modifier, strength) == 4);
const _: () = assert!(site::MODIFIER_INDEX % std::mem::align_of::<i32>() == 0);
const _: () = assert!(site::MODIFIER_SECONDARY % std::mem::align_of::<i32>() == 0);

/// # Safety
/// base must be the still-mapped known title image whose phone-exposure
/// signatures were checked before the hooks were installed.
unsafe fn resolve(base: usize, hash: u32) -> i32 {
    // SAFETY: install() verifies the resolver and its modifier-table reference.
    let lookup: Resolve = unsafe { std::mem::transmute(base + site::LOOKUP) };
    // SAFETY: the title's resolver expects its modifier table and a script hash. The table's
    // address is the one the replaced set function loads (its checked bytes hold the
    // displacement), so the resolver reads here what it read when the title called it there.
    unsafe { lookup((base + site::MODIFIER_TABLE) as *const u8, hash) }
}

/// # Safety
/// base must be the still-mapped known title image whose exposure-request
/// function signature was checked before the hooks were installed.
unsafe fn request(base: usize, frames: Option<u32>) {
    if let Some(frames) = frames {
        // SAFETY: install() verified the exposure request function.
        let setter: Request = unsafe { std::mem::transmute(base + site::EXPOSURE_REQUEST) };
        // SAFETY: the title function takes the number of frames to reset.
        unsafe { setter(frames) };
    }
}

/// The reset a set asks for; the title's own while the clear function is the
/// title's (`paired` false).
fn frames_on_set(paired: bool, hash: u32, index: i32) -> Option<u32> {
    if paired { site::request_on_set(hash, index) } else { Some(site::RESET_FRAMES) }
}

/// # Safety
/// The title calls this replacement on its script thread after install()
/// verified the original entry and published the still-mapped image base.
unsafe extern "system" fn set(hash: u32) {
    // Acquire pairs with install()'s Release store, which publishes this image base.
    let base = IMAGE_BASE.load(Ordering::Acquire);
    // SAFETY: the hook is installed only after signature checks; the title image
    // remains mapped, and this replacement runs on the original script thread.
    unsafe {
        let index = resolve(base, hash);
        ((base + site::MODIFIER_INDEX) as *mut i32).write_volatile(index);
        ((base + site::MODIFIER_SECONDARY) as *mut i32).write_volatile(site::UNSET);
        request(base, frames_on_set(PAIRED.load(Ordering::Acquire), hash, index));
    }
}

/// # Safety
/// The title calls this replacement on its script thread after install()
/// verified the original entry and published the still-mapped image base.
unsafe extern "system" fn clear() {
    // Acquire pairs with install()'s Release store, which publishes this image base.
    let base = IMAGE_BASE.load(Ordering::Acquire);
    // SAFETY: the hook is installed only after signature checks; the title image
    // remains mapped, and this replacement runs on the original script thread.
    unsafe {
        let index = ((base + site::MODIFIER_INDEX) as *const i32).read_volatile();
        let frames = site::request_on_clear(index, || resolve(base, site::PHONE));
        ((base + site::MODIFIER_INDEX) as *mut Modifier).write_volatile(Modifier {
            index: site::UNSET,
            strength: 1.0,
        });
        ((base + site::MODIFIER_SECONDARY) as *mut i32).write_volatile(site::UNSET);
        ((base + site::MODIFIER_TRANSITION) as *mut u8).write_volatile(0);
        request(base, frames);
    }
}

/// Returns false only for an explicit off word; unset, empty, and unknown values keep the default on.
fn enabled(value: Option<&OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_PHONE_EXPOSURE", value) != Some(false)
}

/// Puts both functions in with `replace` (entry, its bytes, the function to
/// run instead) and says so in `paired` once neither was refused. `replace`
/// leaves an entry it refuses as it was, and a set function in place alone
/// does what the title's does, so there is nothing to take back.
fn place<E>(
    base: usize,
    paired: &AtomicBool,
    mut replace: impl FnMut(usize, &[u8], usize) -> Result<(), E>,
) -> Result<(), E> {
    replace(base + site::SET, &site::SET_HEAD, set as *const () as usize)?;
    replace(base + site::CLEAR, &site::CLEAR_HEAD, clear as *const () as usize)?;
    paired.store(true, Ordering::Release);
    Ok(())
}

/// Installs the phone-exposure replacements for the known title build.
pub(crate) fn install(hash: &str, base: usize, image_size: usize) {
    let phone_exposure = std::env::var_os("LARP_PHONE_EXPOSURE");
    if !enabled(phone_exposure.as_deref()) || hooks(hash).is_none() {
        return;
    }

    for (rva, size) in [
        // The table and all after it up to the last of its state.
        (site::MODIFIER_TABLE, site::MODIFIER_TRANSITION + 1 - site::MODIFIER_TABLE),
        (site::MODIFIER_INDEX, std::mem::size_of::<Modifier>()),
        (site::MODIFIER_SECONDARY, std::mem::size_of::<i32>()),
        (site::MODIFIER_TRANSITION, std::mem::size_of::<u8>()),
    ] {
        if !site::image_range_valid(base, rva, size, image_size) {
            tracing::warn!(
                rva = format_args!("{rva:#x}"),
                "phone exposure: title data lies outside the mapped image; hook stays off"
            );
            return;
        }
    }

    if let Some(rva) = site::signature_mismatch(|rva, expected| {
        if !site::image_range_valid(base, rva, expected.len(), image_size) {
            return false;
        }
        let address = base + rva;
        // SAFETY: image_range_valid checked the complete mapped range; no title
        // thread runs yet, and the image remains mapped for the process lifetime.
        unsafe { std::slice::from_raw_parts(address as *const u8, expected.len()) == expected }
    }) {
        tracing::warn!(
            rva = format_args!("{rva:#x}"),
            "phone exposure: unexpected title code; hook stays off"
        );
        return;
    }

    // Release publishes the image base before either detour can be entered.
    IMAGE_BASE.store(base, Ordering::Release);
    let placed = place(base, &PAIRED, |target, head, hook| {
        // SAFETY: both entries were checked above and no title thread runs yet; `set` and
        // `clear` have the signatures of the functions they stand in for and do their work.
        unsafe { larp_loader::replace(target, head, hook) }
    });
    match placed {
        Ok(()) => tracing::info!("phone exposure: installed"),
        Err(error) => tracing::warn!(%error, "phone exposure: not installed, the title's own resets stay"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_entry_leaves_the_title_s_own_resets() {
        for refused in [Some(0), Some(1), None] {
            let paired = AtomicBool::new(false);
            let mut entries = Vec::new();
            let placed = place(0x1_0000, &paired, |target, head, hook| {
                entries.push((target - 0x1_0000, head.len(), hook != 0));
                if refused == Some(entries.len() - 1) { Err("refused") } else { Ok(()) }
            });
            let wanted = [(site::SET, site::SET_HEAD.len(), true), (site::CLEAR, site::CLEAR_HEAD.len(), true)];
            assert_eq!(entries, wanted[..refused.map_or(2, |n| n + 1)]);
            assert_eq!(placed.is_ok(), refused.is_none());
            assert_eq!(paired.load(Ordering::Acquire), refused.is_none(), "{refused:?}");
        }
        assert_eq!(frames_on_set(false, site::PHONE, 42), Some(site::RESET_FRAMES));
        assert_eq!(frames_on_set(true, site::PHONE, 42), None);
        assert_eq!(frames_on_set(true, 1, 42), Some(site::RESET_FRAMES));
    }

    #[test]
    fn phone_exposure_switch_defaults_on_and_respects_off_words() {
        let is_enabled = |value: Option<&str>| enabled(value.map(OsStr::new));

        for value in [
            None,
            Some(""),
            Some("   "),
            Some("\"\""),
            Some("maybe"),
            Some("1"),
            Some("on"),
            Some("true"),
            Some("yes"),
        ] {
            assert!(is_enabled(value), "{value:?}");
        }
        for value in [
            Some("0"),
            Some("off"),
            Some("false"),
            Some("no"),
            Some("\"0\""),
        ] {
            assert!(!is_enabled(value), "{value:?}");
        }
    }
}
