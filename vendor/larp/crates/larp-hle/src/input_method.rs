//! The desktop's input method (fcitx, ibus) under Wine, and why the game's
//! keys do not go through it.
//!
//! Wine's X11 driver hands every key of a window to the X input method that
//! `XMODIFIERS` names and waits for it to come back before Windows code can
//! see it, in messages and in `GetAsyncKeyState` alike. The input method
//! takes the keys one by one, and each step needs the window's thread to
//! look at its messages, which a title does once a frame. At a low frame
//! rate a held key's repeats then come in faster than they go through, and
//! every later key, a release too, waits behind them. The mouse does not go
//! that way.
//!
//! The game window needs no input method ([`detached`]), so [`settle`] turns
//! it off for this program in Wine's registry (`UseXIM`), which the driver
//! reads once, when the process first uses a window. Repeats still come
//! then, each as it is made. An input method that runs in the X library
//! itself (`XMODIFIERS` unset, `@im=none`, `@im=local`) is left on: it holds
//! nothing back, and it makes the accented letters of the text dialog.

use std::ffi::OsStr;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, FILETIME};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegDeleteKeyValueW, RegGetValueW,
    RegOpenKeyExW, RegQueryInfoKeyW, RegSetKeyValueW,
};

/// Wine's settings under `HKEY_CURRENT_USER`.
const WINE: &str = r"Software\Wine";
const VALUE: &str = "UseXIM";
/// What [`settle`] writes. Wine reads only the first letter, so the rest
/// tells our value from one the player set.
const OURS: &str = "n (larp)";

/// Whether the game window goes without an input method: always, unless
/// `LARP_IME_DETACH=0`.
pub(crate) fn detached() -> bool {
    detached_by(std::env::var("LARP_IME_DETACH").ok().as_deref())
}

fn detached_by(asked: Option<&str>) -> bool {
    asked.map(str::trim) != Some("0")
}

/// The input method program that X's `XMODIFIERS` names (`@im=fcitx`), if
/// keys go to another program at all.
fn server(modifiers: Option<&str>) -> Option<&str> {
    let (_, rest) = modifiers?.split_once("@im=")?;
    let name = rest.split('@').next().unwrap_or_default().trim();
    (!matches!(name, "" | "none" | "local")).then_some(name)
}

/// What [`settle`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Settled {
    /// Nothing to do: not Wine, no input method program, or
    /// `LARP_IME_DETACH=0`.
    Left,
    /// Keys no longer go through the input method.
    Off,
    /// They do until the next start: something had loaded the X11 driver
    /// before [`settle`], and it may have read its settings before our value
    /// was there.
    NextStart,
    /// They are to go through it again, and may not until the next start: our
    /// value is taken back, and the X11 driver was loaded by then with it.
    BackNextStart,
    /// The player's own `UseXIM` stands.
    Players,
    /// Our override is gone, but a loaded driver may keep it until next start.
    PlayersNextStart,
    /// The registry could not be written (the Win32 error).
    Failed(u32),
}

impl Settled {
    /// Says it in the log, which starts after [`settle`].
    pub fn log(&self) {
        match self {
            Self::Left => {}
            Self::Off => tracing::info!(
                "keyboard: the desktop's input method is off for the game, so held keys cannot delay later ones \
                 (LARP_IME_DETACH=0 leaves it on)"
            ),
            Self::NextStart => tracing::warn!(
                "keyboard: the desktop's input method is off for the game from the next start on; until then held \
                 keys may delay later ones at a low frame rate"
            ),
            Self::BackNextStart => tracing::warn!(
                "keyboard: the desktop's input method is on again for the game from the next start on; until then it \
                 may stay off"
            ),
            Self::Players => tracing::info!("keyboard: UseXIM is set in Wine's registry and is left as it is"),
            Self::PlayersNextStart => tracing::warn!(
                "keyboard: the player's UseXIM setting is restored from the next start on; until then the driver \
                 may keep larp's previous setting"
            ),
            Self::Failed(error) => tracing::warn!(
                error,
                "keyboard: the desktop's input method setting could not be updated for the game; at a low frame rate \
                 held keys may delay later ones if it remains on. Start the game with XMODIFIERS=@im=none to avoid it"
            ),
        }
    }
}

/// Keeps the keys of this program's windows out of an input method program
/// under Wine. Call it before anything makes a window or asks for a key:
/// the driver reads the setting once.
pub fn settle() -> Settled {
    if !larp_core::wine::on_wine() {
        return Settled::Left;
    }
    let Some(exe) = std::env::current_exe().ok().and_then(|p| Some(p.file_name()?.to_str()?.to_owned())) else {
        return Settled::Left;
    };
    let modifiers = std::env::var_os("XMODIFIERS");
    let wanted = detached() && server(modifiers.as_deref().and_then(OsStr::to_str)).is_some();
    settle_in(WINE, &exe, wanted, driver_loaded().then(process_began))
}

/// Whether Wine's X11 driver is in this process and has read its settings.
fn driver_loaded() -> bool {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    // SAFETY: a zero-ended name, live through the call.
    unsafe { !GetModuleHandleW(wide("winex11.drv").as_ptr()).is_null() }
}

/// When this process began, as a `FILETIME`; 0 if Windows does not say.
fn process_began() -> u64 {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let [mut began, mut ended, mut kernel, mut user] = [NO_TIME; 4];
    // SAFETY: this process and four times to write, live through the call.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut began, &mut ended, &mut kernel, &mut user) };
    ticks(began)
}

/// [`settle`] in the settings at `wine`: writes our value if it is `wanted`,
/// takes it back if not, and never touches the player's. `driver_since` is
/// the start of this process if the driver is already in it: the driver has
/// read our value then only if that is older than the process, so one that an
/// earlier start left counts, and one written since does not. Taken back, ours
/// may still hold for a driver that is there, whenever it was written.
fn settle_in(wine: &str, exe: &str, wanted: bool, driver_since: Option<u64>) -> Settled {
    let of_exe = format!(r"{wine}\AppDefaults\{exe}\X11 Driver");
    let set = read(&of_exe);
    let ours = set.as_deref() == Some(OURS);
    // A player's global setting may have appeared since we wrote our own
    // per-app override. Do not mask it on later starts.
    let players_global = wanted && (ours || set.is_none()) && read(&format!(r"{wine}\X11 Driver")).is_some();
    if !wanted || players_global {
        if !ours {
            return if players_global { Settled::Players } else { Settled::Left };
        }
        return match delete(&of_exe) {
            Ok(()) if players_global && driver_since.is_some() => Settled::PlayersNextStart,
            Ok(()) if players_global => Settled::Players,
            Ok(()) if driver_since.is_some() => Settled::BackNextStart,
            Ok(()) => Settled::Left,
            Err(error) => Settled::Failed(error),
        };
    }
    if !ours {
        if set.is_some() {
            return Settled::Players;
        }
        if let Err(error) = write(&of_exe) {
            return Settled::Failed(error);
        }
    }
    match driver_since {
        Some(began) if written(&of_exe) >= began => Settled::NextStart,
        _ => Settled::Off,
    }
}

const NO_TIME: FILETIME = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };

fn ticks(time: FILETIME) -> u64 {
    u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The text of [`VALUE`] at `key`, `None` if it is not there. A text longer
/// than any that Wine's switches take reads as an empty one.
fn read(key: &str) -> Option<String> {
    let (key, value) = (wide(key), wide(VALUE));
    let mut text = [0u16; 64];
    let mut bytes = size_of_val(&text) as u32;
    // SAFETY: zero-ended names and a buffer of `bytes` bytes, all live
    // through the call.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            text.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match status {
        ERROR_FILE_NOT_FOUND => None,
        ERROR_SUCCESS => Some(String::from_utf16_lossy(text.split(|&c| c == 0).next().unwrap_or_default())),
        _ => Some(String::new()),
    }
}

/// When a value at `key` last changed, as a `FILETIME`; if that cannot be
/// read, the end of time: later than any process began.
fn written(key: &str) -> u64 {
    use std::ptr::{null, null_mut};
    let key = wide(key);
    let (mut open, mut time) = (null_mut(), NO_TIME);
    // SAFETY: a zero-ended name and a handle to write, live through the call.
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_QUERY_VALUE, &mut open) } != ERROR_SUCCESS {
        return u64::MAX;
    }
    // SAFETY: the key just opened, closed here, and a time to write; the rest
    // is not asked for.
    let status = unsafe {
        let status = RegQueryInfoKeyW(
            open,
            null_mut(),
            null_mut(),
            null(),
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut time,
        );
        RegCloseKey(open);
        status
    };
    if status == ERROR_SUCCESS { ticks(time) } else { u64::MAX }
}

fn write(key: &str) -> Result<(), u32> {
    let (key, value, text) = (wide(key), wide(VALUE), wide(OURS));
    // SAFETY: zero-ended names and text, live through the call; the size is
    // the text's own.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            REG_SZ,
            text.as_ptr().cast(),
            size_of_val(text.as_slice()) as u32,
        )
    };
    if status == ERROR_SUCCESS { Ok(()) } else { Err(status) }
}

fn delete(key: &str) -> Result<(), u32> {
    let (key, value) = (wide(key), wide(VALUE));
    // SAFETY: zero-ended names that live through the call.
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(status) }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Registry::RegDeleteTreeW;

    use super::*;

    #[test]
    fn only_another_programs_input_method_is_one_the_keys_wait_for() {
        for (modifiers, name) in [
            (Some("@im=fcitx"), Some("fcitx")),
            (Some("@im=ibus"), Some("ibus")),
            (Some("@foo=bar@im=SCIM@x=y"), Some("SCIM")),
            (Some("@im=none"), None),
            (Some("@im=local"), None),
            (Some("@im="), None),
            (Some(""), None),
            (Some("fcitx"), None),
            (None, None),
        ] {
            assert_eq!(server(modifiers), name, "XMODIFIERS={modifiers:?}");
        }
    }

    #[test]
    fn only_0_keeps_the_input_method() {
        assert!(!detached_by(Some("0")));
        assert!(!detached_by(Some("0 ")), "as cmd stores it");
        for asked in [None, Some(""), Some("1")] {
            assert!(detached_by(asked), "{asked:?}");
        }
    }

    /// A key of this test's own in place of Wine's, gone at the end.
    struct Settings(String);

    impl Settings {
        fn new(test: &str) -> Self {
            Self(format!(r"Software\larp-tests\{}-{test}", std::process::id()))
        }

        fn set(&self, key: &str, text: &str) {
            let (key, value, text) = (wide(&format!(r"{}\{key}", self.0)), wide(VALUE), wide(text));
            // SAFETY: zero-ended names and text, live through the call.
            let status = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    value.as_ptr(),
                    REG_SZ,
                    text.as_ptr().cast(),
                    size_of_val(text.as_slice()) as u32,
                )
            };
            assert_eq!(status, ERROR_SUCCESS);
        }

        fn get(&self, key: &str) -> Option<String> {
            read(&format!(r"{}\{key}", self.0))
        }
    }

    impl Drop for Settings {
        fn drop(&mut self) {
            // SAFETY: a zero-ended name of this test's own key.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&self.0).as_ptr()) };
        }
    }

    /// Where Wine's X11 driver looks for a program's own settings.
    const GAME: &str = r"AppDefaults\larp.exe\X11 Driver";

    #[test]
    fn the_input_method_is_off_for_this_program_only_and_comes_back() {
        let wine = Settings::new("comes-back");
        assert_eq!(settle_in(&wine.0, "larp.exe", false, None), Settled::Left);
        assert_eq!(wine.get(GAME), None);
        assert_eq!(settle_in(&wine.0, "larp.exe", true, None), Settled::Off);
        let set = wine.get(GAME).expect("a value for the game");
        assert!(!set.starts_with(['y', 'Y', 't', 'T', '1']), "Wine reads {set:?} as off");
        assert_eq!(wine.get("X11 Driver"), None, "no other program is changed");
        assert_eq!(settle_in(&wine.0, "larp.exe", true, None), Settled::Off, "the next start");
        assert_eq!(settle_in(&wine.0, "larp.exe", false, None), Settled::Left);
        assert_eq!(wine.get(GAME), None, "given back when it is not wanted");
    }

    #[test]
    fn a_value_the_driver_did_not_see_counts_from_the_next_start() {
        let wine = Settings::new("late");
        let this = process_began();
        assert_ne!(this, 0);
        assert_eq!(settle_in(&wine.0, "larp.exe", true, Some(this)), Settled::NextStart, "written now");
        assert_eq!(
            settle_in(&wine.0, "larp.exe", true, Some(this)),
            Settled::NextStart,
            "there already, but another start wrote it after this process began"
        );
        assert_eq!(settle_in(&wine.0, "larp.exe", true, None), Settled::Off, "the driver has yet to read it");
        // A process that began after the value was written.
        let next = written(&format!(r"{}\{GAME}", wine.0)) + 1;
        assert_eq!(settle_in(&wine.0, "larp.exe", true, Some(next)), Settled::Off, "its driver read our value");
    }

    #[test]
    fn a_value_taken_back_after_the_driver_came_counts_from_the_next_start() {
        let wine = Settings::new("taken-back");
        assert_eq!(settle_in(&wine.0, "larp.exe", true, None), Settled::Off, "an earlier start");
        let next = written(&format!(r"{}\{GAME}", wine.0)) + 1;
        assert_eq!(settle_in(&wine.0, "larp.exe", false, Some(next)), Settled::BackNextStart, "its driver read our value");
        assert_eq!(wine.get(GAME), None);
        assert_eq!(settle_in(&wine.0, "larp.exe", false, Some(next)), Settled::Left, "nothing of ours is left");
        // A setting of the player's own is not ours to take back.
        wine.set(GAME, "N");
        assert_eq!(settle_in(&wine.0, "larp.exe", false, Some(next)), Settled::Left);
        assert_eq!(wine.get(GAME).as_deref(), Some("N"));
    }

    #[test]
    fn a_later_global_player_setting_replaces_only_our_app_override() {
        for (test, value, loaded, expected) in [
            ("new-global-y", "Y", false, Settled::Players),
            ("new-global-n-loaded", "N", true, Settled::PlayersNextStart),
        ] {
            let wine = Settings::new(test);
            assert_eq!(settle_in(&wine.0, "larp.exe", true, None), Settled::Off);
            assert_eq!(wine.get(GAME).as_deref(), Some(OURS));
            wine.set("X11 Driver", value);
            let driver = loaded.then(|| process_began());
            assert_eq!(settle_in(&wine.0, "larp.exe", true, driver), expected);
            assert_eq!(wine.get(GAME), None);
            assert_eq!(wine.get("X11 Driver").as_deref(), Some(value));
            // Later launches do not put our override back over the player's.
            assert_eq!(settle_in(&wine.0, "larp.exe", true, None), Settled::Players);
            assert_eq!(wine.get(GAME), None);
        }
    }

    #[test]
    fn the_players_own_setting_stands() {
        for (test, key, text) in [("own-y", GAME, "Y"), ("own-n", GAME, "N"), ("all", "X11 Driver", "y")] {
            let wine = Settings::new(test);
            wine.set(key, text);
            assert_eq!(settle_in(&wine.0, "larp.exe", true, None), Settled::Players, "{key}={text}");
            assert_eq!(settle_in(&wine.0, "larp.exe", false, None), Settled::Left, "{key}={text}");
            assert_eq!(wine.get(key).as_deref(), Some(text));
        }
    }
}
