//! Leaves the keyboard and mouse to a mod that gives them to the title itself
//! (TrueKeys, JF PC Native Controls).
//!
//! Beside such a mod our own handling presses everything a second time. While
//! one is there [`claimed`] is true, [`super::mouse::mnk_enabled`] is false
//! with it, and so nothing of ours takes the keyboard or the mouse: no key on
//! the pad, no action set, no mouse camera, no captured pointer. Pads and the
//! title's own keyboard device stay.
//!
//! Only a library that is loaded counts. A file in a folder does nothing by
//! itself: the mods can be off (Safe Mode, `LARP_NO_MODS`) or have failed to
//! load, and then our handling is the only one there is.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mod {
    TrueKeys,
    JfPcNativeControls,
}

const LIBRARIES: [(&str, Mod); 6] = [
    ("truekeys.dll", Mod::TrueKeys),
    ("truekeys.asi", Mod::TrueKeys),
    ("native-truekeys.dll", Mod::TrueKeys),
    ("native_truekeys.dll", Mod::TrueKeys),
    ("tkc-controls.dll", Mod::TrueKeys),
    ("native_input.dll", Mod::JfPcNativeControls),
];
/// TrueKeys can take the place of the title's `amd_fidelityfx_loader_xbox.dll`,
/// which it then loads under this name.
const DISPLACED_LOADER: &str = "amd_fidelityfx_loader_xbox_original.dll";

static CLAIMED: AtomicBool = AtomicBool::new(false);
static POLICY: LazyLock<Policy> = LazyLock::new(Policy::from_env);
static LATE: Mutex<Late> = Mutex::new(Late::new());

/// A mod has the keyboard and mouse, or the switch gives them away. Once true
/// it stays so.
pub(crate) fn claimed() -> bool {
    #[cfg(test)]
    if CLAIMED_HERE.get() {
        return true;
    }
    CLAIMED.load(Ordering::Relaxed)
}

#[cfg(test)]
thread_local! {
    /// [`claimed`] on this test's thread alone.
    pub(super) static CLAIMED_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Policy {
    /// `LARP_NATIVE_KBM_PASSTHROUGH`; `None`: as the loaded libraries say.
    passthrough: Option<bool>,
    /// `LARP_TRUEKEYS`: the same for TrueKeys alone.
    truekeys: Option<bool>,
}

impl Policy {
    fn from_env() -> Self {
        let read = |name: &str| said(name, std::env::var_os(name).as_deref());
        Self { passthrough: read("LARP_NATIVE_KBM_PASSTHROUGH"), truekeys: read("LARP_TRUEKEYS") }
    }

    /// The switch that gives the keyboard and mouse away without a look.
    fn asked(self) -> Option<&'static str> {
        match (self.passthrough, self.truekeys) {
            (Some(true), _) => Some("LARP_NATIVE_KBM_PASSTHROUGH"),
            (None, Some(true)) => Some("LARP_TRUEKEYS"),
            _ => None,
        }
    }

    fn looks_for(self, kbm: Mod) -> bool {
        self.passthrough != Some(false) && !(kbm == Mod::TrueKeys && self.truekeys == Some(false))
    }
}

fn said(name: &str, value: Option<&OsStr>) -> Option<bool> {
    let auto = value.and_then(OsStr::to_str).is_some_and(|v| v.trim().eq_ignore_ascii_case("auto"));
    if auto { None } else { larp_core::switch::asked_in(name, value) }
}

/// JF PC Native Controls with `PhoneOnly` on has only the phone's keys.
fn phone_only(options: &str) -> bool {
    options
        .lines()
        .filter_map(|line| line.split(['#', ';']).next()?.split_once('='))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("PhoneOnly"))
        .is_some_and(|(_, value)| larp_core::switch::on_off(value) == Some(true))
}

/// The library that takes the keyboard and mouse, if one of them is loaded.
/// `loaded`: the file a name was loaded from.
fn owner(policy: Policy, loaded: impl Fn(&str) -> Option<PathBuf>) -> Option<&'static str> {
    if policy.looks_for(Mod::TrueKeys) && loaded(DISPLACED_LOADER).is_some() {
        return Some(DISPLACED_LOADER);
    }
    LIBRARIES.into_iter().filter(|&(_, kbm)| policy.looks_for(kbm)).find_map(|(name, kbm)| {
        let file = loaded(name)?;
        let options = || std::fs::read_to_string(file.with_file_name("native-input").join("native-input.ini"));
        let phone = kbm == Mod::JfPcNativeControls && options().is_ok_and(|text| phone_only(&text));
        (!phone).then_some(name)
    })
}

/// The file of the title's or of our process' library `name`, if it is loaded.
fn loaded(name: &str) -> Option<PathBuf> {
    crate::runtime::image_named(name).and_then(crate::runtime::image_path).or_else(|| host_library(name))
}

#[cfg(windows)]
fn host_library(name: &str) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};

    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: a NUL-terminated name; the call takes no reference to the module.
    let module = unsafe { GetModuleHandleW(wide.as_ptr()) };
    if module.is_null() {
        return None;
    }
    let mut path = vec![0u16; 32_768];
    // SAFETY: writes at most `path.len()` units into `path`. A module unloaded since fails the call.
    let len = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) } as usize;
    (len != 0 && len < path.len()).then(|| std::ffi::OsString::from_wide(&path[..len]).into())
}

#[cfg(not(windows))]
fn host_library(_: &str) -> Option<PathBuf> {
    None
}

fn claim(by: &str) {
    if !CLAIMED.swap(true, Ordering::Relaxed) {
        tracing::info!(
            by,
            "input: keyboard and mouse left to a native controls mod; pads stay (LARP_NATIVE_KBM_PASSTHROUGH=0 takes them back)"
        );
    }
}

/// The look at the start, after the mods are loaded and before any hook of
/// the keyboard and mouse is placed: with a mod there, none is.
pub fn look_at_start() {
    if let Some(by) = POLICY.asked().or_else(|| owner(*POLICY, loaded)) {
        claim(by);
    }
}

/// The later looks, from each input poll: a mod can load another library on a
/// thread of its own, and the title's libraries start with the title. Not with
/// `LARP_NATIVE_KBM` on, whose hooks are in for the whole run.
pub(super) fn look_again(now: u64) {
    if claimed() || crate::nativekbm::on() {
        return;
    }
    let due = LATE.lock().unwrap_or_else(|e| e.into_inner()).due(now);
    if due && let Some(by) = owner(*POLICY, loaded) {
        claim(by);
    }
}

/// One look a second for the first half minute of input.
struct Late {
    next: u64,
    until: Option<u64>,
}

impl Late {
    const EVERY_US: u64 = 1_000_000;
    const WINDOW_US: u64 = 30_000_000;

    const fn new() -> Self {
        Self { next: 0, until: None }
    }

    fn due(&mut self, now: u64) -> bool {
        let until = *self.until.get_or_insert(now.saturating_add(Self::WINDOW_US));
        if now < self.next || now > until {
            return false;
        }
        self.next = now.saturating_add(Self::EVERY_US);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUTO: Policy = Policy { passthrough: None, truekeys: None };

    #[test]
    fn the_switches_give_the_keyboard_away_or_keep_it() {
        let set = |passthrough, truekeys| Policy { passthrough, truekeys };
        assert_eq!(AUTO.asked(), None);
        assert_eq!(set(Some(true), Some(false)).asked(), Some("LARP_NATIVE_KBM_PASSTHROUGH"));
        assert_eq!(set(None, Some(true)).asked(), Some("LARP_TRUEKEYS"));
        assert_eq!(set(Some(false), Some(true)).asked(), None);
        let both = |policy: Policy| [Mod::TrueKeys, Mod::JfPcNativeControls].map(|kbm| policy.looks_for(kbm));
        assert_eq!(both(AUTO), [true, true]);
        assert_eq!(both(set(None, Some(false))), [false, true]);
        assert_eq!(both(set(Some(false), None)), [false, false]);
        for (value, meant) in [("auto", None), (" AUTO ", None), ("", None), ("1", Some(true)), ("off", Some(false))] {
            assert_eq!(said("LARP_TRUEKEYS", Some(OsStr::new(value))), meant, "{value:?}");
        }
        assert_eq!(said("LARP_TRUEKEYS", None), None);
    }

    /// Mods that are off or did not load leave their files behind; only a loaded library has the keys.
    #[test]
    fn only_a_loaded_library_takes_the_keyboard() {
        let dir = std::env::temp_dir().join(format!("larp-native-kbm-{}", std::process::id()));
        let options = dir.join("native-input");
        std::fs::create_dir_all(&options).unwrap();
        for (file, _) in LIBRARIES {
            std::fs::write(dir.join(file), b"").unwrap();
        }
        std::fs::write(dir.join("truekeys.ini"), b"").unwrap();
        assert_eq!(owner(AUTO, |_| None), None, "files alone");
        for (file, kbm) in LIBRARIES {
            let one = |name: &str| (name == file).then(|| dir.join(file));
            assert_eq!(owner(AUTO, one), Some(file));
            let no_truekeys = Policy { truekeys: Some(false), ..AUTO };
            assert_eq!(owner(no_truekeys, one).is_some(), kbm != Mod::TrueKeys);
            assert_eq!(owner(Policy { passthrough: Some(false), ..AUTO }, one), None);
        }
        let displaced = |name: &str| (name == DISPLACED_LOADER).then(|| dir.join(name));
        assert_eq!(owner(AUTO, displaced), Some(DISPLACED_LOADER));
        let jf = |name: &str| (name == "native_input.dll").then(|| dir.join(name));
        for (text, takes) in [("[NativeInput]\nPhoneOnly = true\n", false), ("phoneonly=1", false), ("PhoneOnly=0", true), ("; PhoneOnly=1", true)] {
            std::fs::write(options.join("native-input.ini"), text).unwrap();
            assert_eq!(owner(AUTO, jf).is_some(), takes, "{text:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_library_of_the_process_is_found_by_its_name() {
        let kernel = loaded("KERNEL32.dll").expect("always loaded");
        assert!(kernel.file_name().is_some_and(|name| name.eq_ignore_ascii_case("kernel32.dll")), "{kernel:?}");
        assert_eq!(loaded("larp-no-such-library.dll"), None);
    }

    #[test]
    fn the_later_looks_are_one_a_second_and_end() {
        let mut late = Late::new();
        let start = 5_000_000;
        assert!(late.due(start));
        assert!(!late.due(start + Late::EVERY_US - 1));
        assert!(late.due(start + Late::EVERY_US));
        assert!(late.due(start + Late::WINDOW_US));
        assert!(!late.due(start + Late::WINDOW_US + Late::EVERY_US));
    }
}
