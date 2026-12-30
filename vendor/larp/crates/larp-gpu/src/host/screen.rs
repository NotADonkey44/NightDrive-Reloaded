//! Session power can change without a window message or a change in the
//! desktop monitor count. Watch once per host, across window replacements.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, POWERBROADCAST_SETTING,
    PowerSettingRegisterNotification, PowerSettingUnregisterNotification,
};
use windows::Win32::System::SystemServices::GUID_SESSION_DISPLAY_STATUS;
use windows::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_CALLBACK, GetSystemMetrics, PBT_POWERSETTINGCHANGE, SM_CMONITORS,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Power {
    Off,
    On,
    Dim,
}

#[derive(Default)]
struct Display {
    power: Option<Power>,
    requested: Option<Instant>,
    last_check: Option<Instant>,
    check_monitor: bool,
}

impl Display {
    fn request(&mut self, now: Instant) {
        self.requested = Some(now);
        self.check_monitor = true;
    }

    fn changed(&mut self, value: u32) -> Option<Power> {
        let power = match value {
            0 => Power::Off,
            1 => Power::On,
            2 => Power::Dim,
            _ => return None,
        };
        self.requested = None;
        if power != Power::Off {
            self.last_check = None;
        }
        self.check_monitor = true;
        (self.power.replace(power) != Some(power)).then_some(power)
    }
}

static DISPLAY: Mutex<Display> = Mutex::new(Display {
    power: None,
    requested: None,
    last_check: None,
    check_monitor: true,
});
static GUARD: OnceLock<bool> = OnceLock::new();

// SC_MONITORPOWER can precede the session notification. A window can
// ignore the command, so only a confirmed Off can hold generation off.
const NOTICE: Duration = Duration::from_secs(1);
// Refresh a stale Off through another current-state notification. An
// attached monitor alone is no evidence that a sleeping display woke.
const REFRESH: Duration = Duration::from_secs(30);

/// The shown window was asked to put its monitor on standby or turn it off.
pub(super) fn sleep_requested() {
    DISPLAY.lock().unwrap_or_else(|e| e.into_inner()).request(Instant::now());
}

/// Limit only this Streamline present. Leave the player's selection intact.
pub(crate) fn dlssg_count(asked: u32) -> u32 {
    if asked == 0 || GUARD.get() != Some(&true) {
        return asked;
    }
    count_for(&DISPLAY, asked, Instant::now, || {
        super::monitor_rect_pixels(HWND(super::presentation_hwnd())).is_some()
    }, || crate::memdiag::schedule(refresh))
}

fn refresh() {
    let allowed = WATCH.lock().unwrap_or_else(|e| e.into_inner()).can_refresh();
    let off = DISPLAY.lock().unwrap_or_else(|e| e.into_inner()).power == Some(Power::Off);
    if allowed && off {
        subscribe();
    }
}

fn count_for(
    display: &Mutex<Display>,
    asked: u32,
    now: impl FnOnce() -> Instant,
    monitor: impl FnOnce() -> bool,
    retry: impl FnOnce(),
) -> u32 {
    // Last lock after the presenter. Never call Windows or Streamline under it.
    let mut state = display.lock().unwrap_or_else(|e| e.into_inner());
    if state.power == Some(Power::Off) {
        let now = now();
        if now.saturating_duration_since(*state.last_check.get_or_insert(now)) >= REFRESH {
            state.last_check = Some(now);
            drop(state);
            retry();
        }
        return 0;
    }
    if state.requested.is_some_and(|at| now().saturating_duration_since(at) < NOTICE) {
        return 0;
    }
    if !std::mem::take(&mut state.check_monitor) {
        return asked;
    }
    state.requested = None;
    drop(state);
    let found = monitor();
    let mut state = display.lock().unwrap_or_else(|e| e.into_inner());
    // Another notification during the query invalidates this answer.
    state.check_monitor |= !found;
    if state.check_monitor { 0 } else { asked }
}

fn record(value: u32) {
    let change = DISPLAY.lock().unwrap_or_else(|e| e.into_inner()).changed(value);
    if let Some(power) = change {
        report(Some(power));
    }
}

/// The shown window received WM_DISPLAYCHANGE, even if session power stayed on.
pub(super) fn desktop_changed() {
    DISPLAY.lock().unwrap_or_else(|e| e.into_inner()).check_monitor = true;
    report(None);
}

fn report(power: Option<Power>) {
    // SAFETY: the desktop count is independent of any window's lifetime.
    let monitors = unsafe { GetSystemMetrics(SM_CMONITORS) };
    let state = match power {
        Some(Power::Off) => "off",
        Some(Power::On) => "on",
        Some(Power::Dim) => "dim",
        None => "desktop changed",
    };
    tracing::info!(
        monitors, hdr = crate::hdr::hdr_active(), streamline = crate::slfg::live(),
        sl_shown_per_frame = crate::slfg::shown_per_frame(), manual_fg = ?crate::dlssfg::running(),
        "display: {state}"
    );
}

// Windows can call back during registration. Neither registration nor
// unregistration may hold this mutex or DISPLAY.
#[derive(Default)]
struct Watch {
    handle: Option<HPOWERNOTIFY>,
    stopped: bool,
    unregister_failed: bool,
}

impl Watch {
    fn replace(&mut self, handle: HPOWERNOTIFY) -> Option<HPOWERNOTIFY> {
        if self.stopped { Some(handle) } else { self.handle.replace(handle) }
    }

    fn can_refresh(&self) -> bool {
        !self.stopped && !self.unregister_failed
    }

    fn stop(&mut self) -> Option<HPOWERNOTIFY> {
        self.stopped = true;
        self.handle.take()
    }
}

static WATCH: Mutex<Watch> = Mutex::new(Watch { handle: None, stopped: false, unregister_failed: false });

fn unregister(handle: Option<HPOWERNOTIFY>) {
    let Some(handle) = handle else { return };
    // SAFETY: exactly one caller takes each successful registration.
    let error = unsafe { PowerSettingUnregisterNotification(handle) };
    if error.0 != 0 {
        // Do not accumulate registrations if the previous one cannot be released.
        WATCH.lock().unwrap_or_else(|e| e.into_inner()).unregister_failed = true;
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(|| tracing::warn!(
            error = error.0, "display: Windows could not stop power notifications (said once)"
        ));
    }
}

/// Stop session display notifications on orderly shutdown, including a late registration.
pub fn stop() {
    let old = WATCH.lock().unwrap_or_else(|e| e.into_inner()).stop();
    unregister(old);
}

#[test]
fn screen_shutdown_returns_each_registration_once_even_if_watch_finishes_late() {
    let mut watch = Watch::default();
    assert_eq!(watch.replace(HPOWERNOTIFY(1)), None);
    assert!(watch.can_refresh());
    assert_eq!(watch.replace(HPOWERNOTIFY(3)), Some(HPOWERNOTIFY(1)));
    assert_eq!(watch.stop(), Some(HPOWERNOTIFY(3)));
    assert!(!watch.can_refresh());
    assert_eq!(watch.stop(), None);
    assert_eq!(watch.replace(HPOWERNOTIFY(2)), Some(HPOWERNOTIFY(2)));
    assert_eq!(watch.stop(), None);
}

/// Called once by the host initializer. Wine does not own Windows session power.
pub(super) fn watch() {
    if super::on_wine() {
        return;
    }
    let _ = GUARD.set(larp_core::switch::asked("LARP_SL_DISPLAY_POWER").unwrap_or(true));
    subscribe();
}

fn subscribe() {
    struct Recipient(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS);
    // SAFETY: the only instance is immutable, with a null context and a
    // function pointer. Windows reads it and can never outlive it.
    unsafe impl Sync for Recipient {}
    static RECIPIENT: Recipient = Recipient(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(power_changed),
        Context: std::ptr::null_mut(),
    });
    let mut handle = std::ptr::null_mut();
    // SAFETY: the callback and its parameters live for the process.
    let error = unsafe {
        PowerSettingRegisterNotification(
            &GUID_SESSION_DISPLAY_STATUS, DEVICE_NOTIFY_CALLBACK,
            HANDLE(std::ptr::from_ref(&RECIPIENT.0).cast_mut().cast()), &mut handle,
        )
    };
    if error.0 == 0 {
        let old = WATCH.lock().unwrap_or_else(|e| e.into_inner()).replace(HPOWERNOTIFY(handle as isize));
        unregister(old);
    } else {
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(|| tracing::warn!(
            error = error.0, "display: Windows refused session power notifications (said once)"
        ));
    }
}

/// # Safety
/// Windows supplies a POWERBROADCAST_SETTING and its trailing bytes for
/// PBT_POWERSETTINGCHANGE. They are valid only during this call.
unsafe extern "system" fn power_changed(
    _: *const std::ffi::c_void, event: u32, data: *const std::ffi::c_void,
) -> u32 {
    if event == PBT_POWERSETTINGCHANGE && !data.is_null() {
        let setting = data.cast::<POWERBROADCAST_SETTING>();
        // SAFETY: check the setting and length before copying its DWORD.
        // The trailing byte array need not be aligned as a DWORD.
        unsafe {
            if (*setting).PowerSetting == GUID_SESSION_DISPLAY_STATUS && (*setting).DataLength == 4 {
                let value = (&raw const (*setting).Data).cast::<u32>().read_unaligned();
                let _ = std::panic::catch_unwind(|| record(value));
            }
        }
    }
    0
}

#[test]
fn screen_power_reports_each_transition_once() {
    let mut display = Display::default();
    assert_eq!(display.changed(1), Some(Power::On));
    assert_eq!(display.changed(1), None);
    assert_eq!(display.changed(2), Some(Power::Dim));
    assert_eq!(display.changed(0), Some(Power::Off));
    assert_eq!(display.changed(9), None);
    assert_eq!(display.changed(0), None);
    assert_eq!(display.changed(1), Some(Power::On));
}

#[test]
fn screen_sleep_refreshes_a_missed_wake_without_guessing_from_monitor_presence() {
    let display = Mutex::new(Display::default());
    let start = Instant::now();
    let power = |value| { display.try_lock().expect("outside display lock").changed(value) };
    assert_eq!(power(0), Some(Power::Off));
    let count = |at| count_for(&display, 2, || at, || true, || panic!("early refresh"));
    assert_eq!(count(start), 0);
    assert_eq!(count_for(&display, 2, || start + REFRESH, || true, || {
        assert_eq!(power(0), None);
    }), 0);
    assert_eq!(count(start + REFRESH), 0);
    let later = start + REFRESH * 2;
    assert_eq!(count_for(&display, 2, || later, || true, || {
        assert_eq!(power(1), Some(Power::On));
    }), 0);
    assert_eq!(count_for(&display, 2, || later, || false, || {}), 0);
    assert_eq!(count(later), 2);
}

#[test]
fn screen_sleep_waits_for_power_and_a_monitor() {
    let display = Mutex::new(Display::default());
    let start = Instant::now();
    let count = |asked, found| count_for(&display, asked, || start + NOTICE, || found, || {});
    let power = |value| {
        let _ = display.lock().unwrap().changed(value);
    };

    power(2);
    assert_eq!(count(2, true), 2, "a dim screen is usable");
    assert_eq!(count_for(&display, 2, || start, || panic!("steady frame"), || {}), 2);
    display.lock().unwrap().request(start);
    assert_eq!(count_for(&display, 2, || start, || true, || {}), 0, "before confirmation");
    assert_eq!(count(2, true), 2, "ignored command expires");
    power(0);
    assert_eq!(count(2, true), 0, "sleeping monitor still attached");
    power(1);
    assert_eq!(count(2, false), 0, "wake can precede the monitor");
    let interrupted = count_for(&display, 2, || start, || {
        power(0);
        true
    }, || {});
    assert_eq!(interrupted, 0);
    assert_eq!(count(2, true), 0, "a newer off wins");
    power(1);
    assert_eq!(count(1, true), 1, "use the current setting");
    assert_eq!(count(0, true), 0);
}
