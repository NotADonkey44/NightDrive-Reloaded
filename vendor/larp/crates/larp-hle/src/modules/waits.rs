//! The title's `Sleep`, passed to the host with the call's place in the
//! title noted for the frame's waits (`larp_gpu::framewaits`): its
//! polls sleep where its render thread ends a frame and where one of its
//! pools has run out, and only the place tells those apart.
//!
//! The optional `LARP_WAIT_SPIN_US` setting lets all title-imported non-alertable single-object waits poll briefly
//! before blocking; it has no caller-RVA filter. It is off by default; see the FAQ before enabling it.
#![allow(non_snake_case)]

use std::hint::spin_loop;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    WaitForSingleObject as host_wait_for_single_object,
    WaitForSingleObjectEx as host_wait_for_single_object_ex,
};

use larp_core::config::parse_saturating_u128;

use crate::{HleModule, hle_export, runtime};

// A clock candidate must remain below 5% of ONE logical processor in
// three 500-ms windows. Machine-wide CPU usage is never used here.
const PACER_WINDOW_US: u64 = 500_000;
// Tolerate ordinary scheduling jitter; a quarter-second break no longer
// looks like a continuously running audio clock.
const PACER_MAX_GAP_US: u64 = 250_000;
const PACER_MIN_SHORT_SLEEPS: u32 = 32;
const PACER_GOOD_WINDOWS: u8 = 3;
const PACER_BUSY_WINDOWS: u8 = 2;
const PACER_REVOKE_BUSY_PERCENT: u64 = 10;
const MAX_PACER_THREADS: u32 = 6;
const IDLE_PACER_BUSY_PERCENT: u64 = 5;
const MOST_PACER_THREADS: u32 = 16;

thread_local! {
    static TIMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// Short-sleep audio pacer threads in `"Pro Audio"` now (at most [`pacer_places`]).
static PACERS: AtomicU32 = AtomicU32::new(0);

/// How many pacer threads get into the sound class, and for how many of them any pacer will do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PacerPlaces {
    most: u32,
}

impl PacerPlaces {
    /// Whether a thread that works `busy` percent of the time may have a place with `taken` taken.
    fn admits(self, taken: u32, busy: u64) -> bool {
        taken < self.most && busy < IDLE_PACER_BUSY_PERCENT
    }
}

/// The override changes capacity only, never the low-CPU safety rule.
fn pacer_places() -> PacerPlaces {
    static PLACES: OnceLock<PacerPlaces> = OnceLock::new();
    *PLACES.get_or_init(|| {
        let places = pacer_places_of(std::env::var_os("LARP_SOUND_PACERS").as_deref());
        if std::env::var_os("LARP_SOUND_PACERS").is_some() {
            tracing::info!(
                most = places.most,
                "audio: places in the sound class for threads that sleep 1 and 2 ms (LARP_SOUND_PACERS)"
            );
        }
        places
    })
}

fn pacer_places_of(value: Option<&std::ffi::OsStr>) -> PacerPlaces {
    match larp_core::switch::number_in::<u32>("LARP_SOUND_PACERS", value) {
        Some(n) => {
            let most = n.clamp(1, MOST_PACER_THREADS);
            PacerPlaces { most }
        }
        None => PacerPlaces { most: MAX_PACER_THREADS },
    }
}

/// A place taken in a count of them, given back when it is dropped.
struct PacerPlace(&'static AtomicU32);

impl PacerPlace {
    /// A place in `counter` for a thread that works `busy` percent of the time, if there is one.
    fn take(counter: &'static AtomicU32, places: PacerPlaces, busy: u64) -> Option<PacerPlace> {
        // Relaxed: the count orders nothing else.
        counter
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| places.admits(n, busy).then_some(n + 1))
            .ok()
            .map(|_| PacerPlace(counter))
    }
}

impl Drop for PacerPlace {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PacerDecision { Keep, Promote, Revoke }

#[derive(Default)]
struct PacerSamples {
    start_us: Option<u64>,
    cpu: u64,
    last_short_us: Option<u64>,
    short: u32,
    good: u8,
    busy: u8,
}

impl PacerSamples {
    fn reset(&mut self) { *self = Self::default(); }

    fn observe(&mut self, now_us: u64, cpu: u64, short_sleep: bool) -> PacerDecision {
        if !short_sleep || self.last_short_us.is_some_and(|last| now_us.saturating_sub(last) > PACER_MAX_GAP_US) {
            self.reset();
            return PacerDecision::Revoke;
        }
        self.last_short_us = Some(now_us);
        self.short = self.short.saturating_add(1);
        let Some(start) = self.start_us else {
            self.start_us = Some(now_us);
            self.cpu = cpu;
            return PacerDecision::Keep;
        };
        let wall = now_us.saturating_sub(start);
        if wall < PACER_WINDOW_US { return PacerDecision::Keep; }
        let busy = pacer_busy_percent(cpu.saturating_sub(self.cpu), wall.saturating_mul(10));
        let enough = self.short >= PACER_MIN_SHORT_SLEEPS;
        self.start_us = Some(now_us);
        self.cpu = cpu;
        self.short = 0;
        let Some(busy) = busy else { self.reset(); return PacerDecision::Revoke; };
        if !enough { self.reset(); return PacerDecision::Revoke; }
        if busy < IDLE_PACER_BUSY_PERCENT {
            self.good = self.good.saturating_add(1);
            self.busy = 0;
            if self.good >= PACER_GOOD_WINDOWS { PacerDecision::Promote } else { PacerDecision::Keep }
        } else {
            self.good = 0;
            self.busy = if busy >= PACER_REVOKE_BUSY_PERCENT { self.busy.saturating_add(1) } else { 0 };
            if self.busy >= PACER_BUSY_WINDOWS { PacerDecision::Revoke } else { PacerDecision::Keep }
        }
    }
}

struct PacerState {
    epoch: Instant,
    samples: PacerSamples,
    eligible: Option<bool>,
    explicit: bool,
    place: Option<PacerPlace>,
}

impl PacerState {
    fn new() -> Self {
        Self { epoch: Instant::now(), samples: PacerSamples::default(), eligible: None, explicit: false, place: None }
    }
}

thread_local! {
    // Dropping PLACE and the separate MMCSS guest task at thread exit gives
    // back both resources, regardless of their TLS destruction order.
    static PACER: std::cell::RefCell<PacerState> = std::cell::RefCell::new(PacerState::new());
}

/// Explicit feeder identification supersedes inference immediately. The audio
/// module has already upgraded the shared task before this drops its slot.
pub(crate) fn explicit_sound_thread() {
    let _ = PACER.try_with(|state| {
        let mut state = state.borrow_mut();
        state.explicit = true;
        state.place.take();
        state.samples.reset();
    });
}

fn eligible_clock(name: &str, starts_in_title: bool) -> bool {
    let name = name.to_ascii_lowercase();
    starts_in_title && name != "title-main" && !name.contains("worker") && !name.contains("job")
}

/// Command processing proves audio work, but known general-purpose threads
/// must not inherit an audio task for the rest of their unrelated workload.
pub(crate) fn processing_thread_name() -> Option<String> {
    let (name, _, _) = who();
    eligible_processing_thread(&name).then_some(name)
}

fn eligible_processing_thread(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let audio_named = ["audio", "sound", "mixer"].iter().any(|part| name.contains(part));
    name != "title-main" && (audio_named || (!name.contains("worker") && !name.contains("job")))
}

/// The calling thread as the pacer line names it: its name (empty: none given), its priority within
/// the process's class, and the routine it started at, in the title's image as an offset from it.
#[cfg(windows)]
fn who() -> (String, i32, String) {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadDescription, GetThreadPriority};
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: the calling thread's pseudo handle; the description is the system's string, ended by
    // a 0 and freed with `LocalFree`.
    let (name, priority) = unsafe {
        let thread = GetCurrentThread();
        let mut name = String::new();
        if GetThreadDescription(thread, &mut text) >= 0 && !text.is_null() {
            let len = (0..256).take_while(|&n| *text.add(n) != 0).count();
            name = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
        }
        (name, GetThreadPriority(thread))
    };
    let title = runtime::main_image().map(|base| (base, runtime::image_size(base)));
    let start = larp_loader::calling_thread_start().map_or_else(String::new, |at| start_text(at, title));
    (name, priority, start)
}

#[cfg(not(windows))]
fn who() -> (String, i32, String) {
    (String::new(), 0, String::new())
}

/// `at` as an offset from the title's image (its base and size) where it lies in it. An address
/// elsewhere is not said: the system puts its libraries in another place at the next start.
fn start_text(at: usize, title: Option<(usize, usize)>) -> String {
    match title {
        Some((base, size)) if (base..base.saturating_add(size)).contains(&at) => format!("title+{:#x}", at - base),
        _ => "outside the title".to_owned(),
    }
}

/// Computes `(cpu_delta * 100) / wall` in 100 ns units using `u128` to prevent
/// multiplication overflow, returning `None` when elapsed wall time is zero.
fn pacer_busy_percent(cpu_delta_100ns: u64, wall_100ns: u64) -> Option<u64> {
    if wall_100ns == 0 {
        return None;
    }
    let pct = (u128::from(cpu_delta_100ns) * 100) / u128::from(wall_100ns);
    Some(u64::try_from(pct).unwrap_or(u64::MAX))
}

/// Calling thread's kernel + user processor time in 100 ns units (`None` on OS error).
#[cfg(windows)]
fn thread_cpu() -> Option<u64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut made, mut ended, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: `GetCurrentThread()` is valid on the calling thread and points to initialized outputs.
    if unsafe { GetThreadTimes(GetCurrentThread(), &mut made, &mut ended, &mut kernel, &mut user) } == 0 {
        return None;
    }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Some(ticks(kernel).saturating_add(ticks(user)))
}

#[cfg(not(windows))]
fn thread_cpu() -> Option<u64> {
    None
}

/// Reassess inferred clock registrations on their own thread at every Sleep
/// boundary. This never revokes an explicitly identified feeder or decoder.
/// Windows' task registration must be reverted by the joining thread: a guest
/// that stops calling Sleep cannot be forcibly demoted from another thread.
fn pacer(ms: u32) {
    if !super::audio::sound_threads() { return; }
    let _ = PACER.try_with(|state| {
        let mut state = state.borrow_mut();
        if state.explicit { return; }
        let short = (1..=2).contains(&ms);
        if state.eligible.is_none() && short {
            let (name, priority, start) = who();
            let eligible = eligible_clock(&name, start.starts_with("title+"));
            state.eligible = Some(eligible);
            TIMED.set(eligible && priority >= 0);
            if !eligible {
                tracing::info!(name, start, "audio: thread excluded from inferred clock scheduling");
            }
        }
        if state.eligible != Some(true) { return; }
        let now = u64::try_from(state.epoch.elapsed().as_micros()).unwrap_or(u64::MAX);
        // GetThreadTimes is queried only at a sample boundary, not on every
        // 1-ms sleep. Intermediate observations only count the cadence.
        let sample_due = state.samples.start_us.is_none_or(|start| now.saturating_sub(start) >= PACER_WINDOW_US);
        let cpu = if sample_due { thread_cpu() } else { Some(state.samples.cpu) };
        let decision = match cpu {
            Some(cpu) => state.samples.observe(now, cpu, short),
            None => { state.samples.reset(); PacerDecision::Revoke }
        };
        match decision {
            PacerDecision::Promote if state.place.is_none() => {
                if let Some(place) = PacerPlace::take(&PACERS, pacer_places(), 0)
                    && super::audio::register_pacer_thread()
                {
                    state.place = Some(place);
                    let (name, priority, start) = who();
                    tracing::info!(name, priority, start, places = pacer_places().most,
                        "audio: sustained low-CPU clock joined Pro Audio");
                }
            }
            PacerDecision::Revoke if state.place.is_some() => {
                if super::audio::revoke_pacer_thread() {
                    state.place.take();
                    state.samples.reset();
                    tracing::info!("audio: inferred clock registration withdrawn; slot returned");
                } else {
                    tracing::warn!("audio: inferred clock revoke refused; task and slot retained for retry");
                }
            }
            _ => {}
        }
    });
}

/// `Sleep(ms)`: the return address is the place, and it is on the stack
/// only here, before any frame of ours.
#[unsafe(naked)]
extern "system" fn Sleep(_ms: u32) {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {from}", from = sym sleep_from::<false>)
}

#[unsafe(naked)]
extern "system" fn timed_Sleep(_ms: u32) {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {from}", from = sym sleep_from::<true>)
}

/// `Sleep(ms)` called from `caller`.
extern "system" fn sleep_from<const TIMED_AUDIO: bool>(ms: u32, caller: usize) {
    // An offset past the image's end is a caller above the title, and
    // reads as one.
    let place = runtime::main_image()
        .and_then(|base| caller.checked_sub(base))
        .unwrap_or(0);
    pacer(ms);
    let began = ((1..=2).contains(&ms) && TIMED.get()).then(Instant::now);
    let sleep = || {
        if !crate::loadwait::sleeps(place, ms) {
            // SAFETY: plain wait.
            unsafe { windows_sys::Win32::System::Threading::Sleep(ms) };
        }
    };
    larp_gpu::framewaits::title_sleep(place, ms, || {
        if TIMED_AUDIO {
            super::apu::workers::timed_sleep(place, ms, sleep);
        } else {
            sleep();
        }
    });
    if let Some(began) = began {
        super::audio::late::title(Duration::from_millis(ms.into()), began.elapsed());
    }
}

/// Maximum spin window accepted from the environment. Longer windows
/// have already shown diminishing returns and can steal time from workers.
const MAX_WAIT_SPIN_US: u32 = 200;

/// Poll cadence while the title's wait is in its short spin window.
const WAIT_POLL_INTERVAL: Duration = Duration::from_micros(1);

/// Parse the opt-in spin window, keeping malformed values and unset values off.
/// Parsed saturating (see [`larp_core::config::parse_saturating_u128`]) so a
/// value past `u32::MAX` -- or past `u128::MAX` -- clamps to the cap like
/// any other too-large value, instead of failing to parse and reading as
/// off. The cap is applied before narrowing to `u32`.
fn parse_wait_spin_us(raw: Option<&str>) -> u32 {
    let parsed = raw.and_then(parse_saturating_u128).unwrap_or(0);
    parsed.min(u128::from(MAX_WAIT_SPIN_US)) as u32
}

/// The spin window is fixed at module initialization, before title imports are resolved.
fn wait_spin_us() -> u32 {
    static SPIN_US: OnceLock<u32> = OnceLock::new();
    *SPIN_US.get_or_init(|| {
        let raw = std::env::var("LARP_WAIT_SPIN_US").ok();
        let requested = raw.as_deref().and_then(parse_saturating_u128);
        let spin_us = parse_wait_spin_us(raw.as_deref());

        if let Some(requested) = requested {
            if requested > u128::from(MAX_WAIT_SPIN_US) {
                tracing::warn!(
                    requested_us = requested.min(u128::from(u64::MAX)) as u64,
                    max_us = MAX_WAIT_SPIN_US,
                    "LARP_WAIT_SPIN_US was clamped"
                );
            }
        } else if raw.is_some() {
            tracing::warn!("invalid LARP_WAIT_SPIN_US; wait polling remains disabled");
        }

        if spin_us != 0 {
            tracing::info!(
                spin_us,
                "opt-in title wait polling enabled (non-alertable single-object waits)"
            );
        }
        spin_us
    })
}

/// Poll a waitable object briefly before making the requested blocking wait.
///
/// A zero-timeout wait is not a peek: if the object is signaled, the call
/// performs the normal acquisition/auto-reset and that result belongs to
/// the caller. Only WAIT_TIMEOUT is safe to retry. If the object is signaled
/// after the last poll, it remains signaled for the final blocking wait.
///
/// A finite timeout can be extended by the spin window plus one in-flight poll;
/// INFINITE remains infinite because internal WAIT_TIMEOUT results are never returned.
#[inline]
fn wait_with_spin(timeout_ms: u32, spin_us: u32, mut wait: impl FnMut(u32) -> u32) -> u32 {
    if timeout_ms == 0 || spin_us == 0 {
        return wait(timeout_ms);
    }

    let deadline = Instant::now() + Duration::from_micros(u64::from(spin_us));
    let mut first_poll = true;
    loop {
        if !first_poll && Instant::now() >= deadline {
            break;
        }
        first_poll = false;

        let result = wait(0);
        if result != WAIT_TIMEOUT {
            return result;
        }

        let now = Instant::now();
        if now >= deadline {
            break;
        }

        let next_poll = now + WAIT_POLL_INTERVAL;
        while {
            let now = Instant::now();
            now < next_poll && now < deadline
        } {
            spin_loop();
        }
    }

    wait(timeout_ms)
}

/// Alertable waits are passed straight through so APC delivery remains exactly
/// the host API's responsibility.
#[inline]
fn wait_ex_with_spin(
    timeout_ms: u32,
    spin_us: u32,
    alertable: i32,
    mut wait: impl FnMut(u32, i32) -> u32,
) -> u32 {
    if alertable != 0 {
        return wait(timeout_ms, alertable);
    }

    wait_with_spin(timeout_ms, spin_us, |timeout| wait(timeout, alertable))
}

/// The title's WaitForSingleObject, with the optional poll-before-block path.
extern "system" fn WaitForSingleObject(handle: HANDLE, timeout_ms: u32) -> u32 {
    wait_with_spin(timeout_ms, wait_spin_us(), |timeout| unsafe {
        host_wait_for_single_object(handle, timeout)
    })
}

/// The title's WaitForSingleObjectEx; alertable waits are never polled.
extern "system" fn WaitForSingleObjectEx(handle: HANDLE, timeout_ms: u32, alertable: i32) -> u32 {
    wait_ex_with_spin(
        timeout_ms,
        wait_spin_us(),
        alertable,
        |timeout, alertable| unsafe { host_wait_for_single_object_ex(handle, timeout, alertable) },
    )
}

pub(crate) fn module() -> HleModule {
    let mut sleep_export = hle_export!(Sleep);
    if super::apu::workers::timing_enabled() {
        sleep_export.address = timed_Sleep as *const () as usize;
    }
    let mut exports = vec![sleep_export];
    // Do not install wait hooks at all unless explicitly enabled. The default
    // path therefore adds no per-wait branch or atomic read.
    if wait_spin_us() != 0 {
        exports.push(hle_export!(WaitForSingleObject));
        exports.push(hle_export!(WaitForSingleObjectEx));
    }

    HleModule {
        name: "waits",
        dlls: &["kernel32.dll", "kernelbase.dll", "api-ms-win-core-synch-*"],
        exports,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, ReleaseMutex, SetEvent,
    };

    #[test]
    fn spin_setting_is_off_by_default_and_bounded() {
        assert_eq!(parse_wait_spin_us(None), 0);
        assert_eq!(parse_wait_spin_us(Some("0")), 0);
        assert_eq!(parse_wait_spin_us(Some(" 50 ")), 50);
        assert_eq!(parse_wait_spin_us(Some("200")), 200);
        assert_eq!(parse_wait_spin_us(Some("201")), MAX_WAIT_SPIN_US);
        assert_eq!(parse_wait_spin_us(Some("4294967295")), MAX_WAIT_SPIN_US);
        // Past `u32::MAX`: clamps like the valid huge value above, not off.
        assert_eq!(parse_wait_spin_us(Some("4294967296")), MAX_WAIT_SPIN_US);
        // Past `u64::MAX`: still a positive overflow, so it saturates and
        // clamps to the cap instead of reading as off (`u64::MAX + 1`).
        assert_eq!(parse_wait_spin_us(Some("18446744073709551615")), MAX_WAIT_SPIN_US);
        assert_eq!(parse_wait_spin_us(Some("18446744073709551616")), MAX_WAIT_SPIN_US);
        assert_eq!(parse_wait_spin_us(Some("99999999999999999999999999")), MAX_WAIT_SPIN_US);
        assert_eq!(parse_wait_spin_us(Some("not-a-number")), 0);
        assert_eq!(parse_wait_spin_us(Some("-1")), 0);
    }

    #[test]
    fn signaled_poll_result_is_returned_without_a_second_wait() {
        let mut calls = Vec::new();
        let result = wait_with_spin(100, 50, |timeout| {
            calls.push(timeout);
            WAIT_OBJECT_0
        });

        assert_eq!(result, WAIT_OBJECT_0);
        assert_eq!(calls, [0]);
    }

    #[test]
    fn zero_timeout_is_not_extended_by_the_spin_window() {
        let mut calls = Vec::new();
        let result = wait_with_spin(0, 50, |timeout| {
            calls.push(timeout);
            WAIT_TIMEOUT
        });

        assert_eq!(result, WAIT_TIMEOUT);
        assert_eq!(calls, [0]);
    }

    #[test]
    fn disabled_spin_uses_the_original_timeout_once() {
        let mut calls = Vec::new();
        let result = wait_with_spin(17, 0, |timeout| {
            calls.push(timeout);
            WAIT_TIMEOUT
        });

        assert_eq!(result, WAIT_TIMEOUT);
        assert_eq!(calls, [17]);
    }

    #[test]
    fn final_wait_keeps_the_callers_original_timeout() {
        for original_timeout in [17, u32::MAX] {
            let mut calls = Vec::new();
            let result = wait_with_spin(original_timeout, 1, |timeout| {
                calls.push(timeout);
                if timeout == 0 {
                    WAIT_TIMEOUT
                } else {
                    WAIT_OBJECT_0
                }
            });

            assert_eq!(result, WAIT_OBJECT_0);
            assert_eq!(calls.first(), Some(&0));
            assert_eq!(calls.last(), Some(&original_timeout));
        }
    }

    #[test]
    fn non_timeout_statuses_are_returned_without_retrying() {
        for status in [0x80, u32::MAX] {
            let mut calls = 0;
            let result = wait_with_spin(17, 50, |_| {
                calls += 1;
                status
            });

            assert_eq!(result, status);
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn alertable_waits_bypass_polling() {
        let mut calls = Vec::new();
        let result = wait_ex_with_spin(17, 50, 1, |timeout, alertable| {
            calls.push((timeout, alertable));
            WAIT_TIMEOUT
        });

        assert_eq!(result, WAIT_TIMEOUT);
        assert_eq!(calls, [(17, 1)]);
    }

    #[test]
    fn auto_reset_event_poll_consumes_the_signal_exactly_once() {
        // SAFETY: create and close an event owned by this test.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        assert!(!event.is_null());
        // SAFETY: event is valid and owned by this test.
        assert_ne!(unsafe { SetEvent(event) }, 0);

        let result = wait_ex_with_spin(u32::MAX, 50, 0, |timeout, alertable| unsafe {
            host_wait_for_single_object_ex(event, timeout, alertable)
        });
        assert_eq!(result, WAIT_OBJECT_0);

        // The successful poll was the caller's wait and consumed the auto-reset
        // signal; it must not be consumed a second time.
        // SAFETY: event remains valid until CloseHandle below.
        assert_eq!(
            unsafe { host_wait_for_single_object(event, 0) },
            WAIT_TIMEOUT
        );
        // SAFETY: close the handle created above.
        assert_ne!(unsafe { CloseHandle(event) }, 0);
    }

    #[test]
    fn abandoned_mutex_result_is_returned_and_ownership_is_granted_once() {
        // SAFETY: create and close a mutex owned by this test.
        let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, std::ptr::null()) };
        assert!(!mutex.is_null());

        let mutex_handle = mutex as usize;
        let owner = std::thread::spawn(move || {
            // SAFETY: the parent keeps the mutex handle open until this thread joins.
            assert_eq!(
                unsafe { host_wait_for_single_object(mutex_handle as HANDLE, u32::MAX) },
                WAIT_OBJECT_0
            );
            // Exiting while owning the mutex deliberately makes it abandoned.
        });
        owner.join().expect("mutex owner thread");

        let mut calls = Vec::new();
        let result = wait_ex_with_spin(1_000, 50, 0, |timeout, alertable| {
            calls.push(timeout);
            // SAFETY: the mutex remains valid and is not owned by another thread.
            unsafe { host_wait_for_single_object_ex(mutex, timeout, alertable) }
        });

        assert_eq!(result, 0x80); // WAIT_ABANDONED_0
        assert_eq!(calls, [0]);
        // SAFETY: WAIT_ABANDONED granted ownership to this thread.
        assert_ne!(unsafe { ReleaseMutex(mutex) }, 0);
        // SAFETY: close the mutex created above.
        assert_ne!(unsafe { CloseHandle(mutex) }, 0);
    }

    #[test]
    fn signal_after_the_spin_window_is_seen_by_the_final_wait() {
        // SAFETY: create an event shared with the signaling test thread.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        assert!(!event.is_null());

        let signal_handle = event as usize;
        let signaler = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            // SAFETY: the parent keeps the event alive until this thread joins.
            assert_ne!(unsafe { SetEvent(signal_handle as HANDLE) }, 0);
        });

        let result = wait_ex_with_spin(60_000, 50, 0, |timeout, alertable| unsafe {
            host_wait_for_single_object_ex(event, timeout, alertable)
        });
        assert_eq!(result, WAIT_OBJECT_0);
        signaler.join().expect("event signaler thread");

        // SAFETY: close the handle created above after the signaler has joined.
        assert_ne!(unsafe { CloseHandle(event) }, 0);
    }

    fn sample_window(samples: &mut PacerSamples, wall: &mut u64, cpu: &mut u64, busy: u64) -> PacerDecision {
        let mut decision = PacerDecision::Keep;
        for _ in 0..50 {
            *wall += 10_000;
            *cpu += 100_000 * busy / 100;
            decision = samples.observe(*wall, *cpu, true);
        }
        decision
    }

    #[test]
    fn a_clock_needs_three_sustained_low_cpu_windows() {
        let mut s = PacerSamples::default();
        let (mut wall, mut cpu) = (0, 0);
        assert_eq!(s.observe(wall, cpu, true), PacerDecision::Keep);
        for expected in [PacerDecision::Keep, PacerDecision::Keep, PacerDecision::Promote] {
            assert_eq!(sample_window(&mut s, &mut wall, &mut cpu, 1), expected);
        }
    }

    #[test]
    fn cpu_usage_is_per_thread_and_a_busy_worker_never_qualifies() {
        let mut s = PacerSamples::default();
        let (mut wall, mut cpu) = (0, 0);
        s.observe(wall, cpu, true);
        for _ in 0..6 {
            assert_ne!(sample_window(&mut s, &mut wall, &mut cpu, 20), PacerDecision::Promote);
        }
        // No logical-CPU count enters the calculation: 20% stays 20% on32cores.
        assert_eq!(pacer_busy_percent(1_000_000, 5_000_000), Some(20));
    }

    #[test]
    fn a_single_busy_window_is_tolerated_but_sustained_work_revokes() {
        let mut s = PacerSamples::default();
        let (mut wall, mut cpu) = (0, 0);
        s.observe(wall, cpu, true);
        for _ in 0..3 { sample_window(&mut s, &mut wall, &mut cpu, 1); }
        assert_eq!(sample_window(&mut s, &mut wall, &mut cpu, 25), PacerDecision::Keep);
        assert_eq!(sample_window(&mut s, &mut wall, &mut cpu, 25), PacerDecision::Revoke);
    }

    #[test]
    fn a_recovered_clock_does_not_flap_after_one_busy_window() {
        let mut s = PacerSamples::default();
        let (mut wall, mut cpu) = (0, 0);
        s.observe(wall, cpu, true);
        sample_window(&mut s, &mut wall, &mut cpu, 30);
        assert_ne!(sample_window(&mut s, &mut wall, &mut cpu, 1), PacerDecision::Revoke);
        assert_eq!(s.busy, 0);
    }

    #[test]
    fn a_long_work_gap_or_non_clock_sleep_withdraws_inference() {
        for ms in [false, true] {
            let mut s = PacerSamples::default();
            s.observe(0, 0, true);
            assert_eq!(s.observe(PACER_MAX_GAP_US + 1, 0, ms), PacerDecision::Revoke);
            assert_eq!(s.good, 0);
        }
        let mut s = PacerSamples::default();
        s.observe(0, 0, true);
        assert_eq!(s.observe(1_000, 0, false), PacerDecision::Revoke);
    }

    #[test]
    fn too_few_short_sleeps_cannot_create_a_clock_registration() {
        let mut s = PacerSamples::default();
        s.observe(0, 0, true);
        // Still within the gap bound, but under32sleeps over half a second.
        for i in 1..10 { s.observe(i * 50_000, 0, true); }
        assert_eq!(s.observe(500_000, 0, true), PacerDecision::Revoke);
    }

    #[test]
    fn main_threads_workers_and_unknown_starts_are_not_inferred_clocks() {
        for name in ["title-main", "TITLE-MAIN", "job pool", "render-worker"] {
            assert!(!eligible_clock(name, true));
        }
        assert!(!eligible_clock("", false));
        assert!(eligible_clock("", true));
        assert!(eligible_clock("audio clock", true));
    }

    #[test]
    fn pcm_processing_keeps_main_and_general_workers_out_but_accepts_audio_workers() {
        for name in ["title-main", "TITLE-MAIN", "job pool", "render-worker"] {
            assert!(!eligible_processing_thread(name), "{name}");
        }
        for name in ["", "audio-worker", "sound job", "mixer", "FMOD mixer"] {
            assert!(eligible_processing_thread(name), "{name}");
        }
    }

    #[test]
    fn explicit_feeder_identification_returns_the_heuristic_slot_immediately() {
        static TAKEN: AtomicU32 = AtomicU32::new(0);
        PACER.with(|state| state.borrow_mut().place = PacerPlace::take(&TAKEN, pacer_places_of(None), 0));
        assert_eq!(TAKEN.load(Ordering::Relaxed), 1);
        explicit_sound_thread();
        assert_eq!(TAKEN.load(Ordering::Relaxed), 0);
        PACER.with(|state| {
            assert!(state.borrow().explicit);
            assert!(state.borrow().place.is_none());
        });
    }

    #[test]
    fn pacer_busy_percent_handles_zero_wall_thresholds_and_large_deltas() {
        assert_eq!(pacer_busy_percent(1_000, 0), None);
        assert_eq!(pacer_busy_percent(0, 1_000), Some(0));
        assert_eq!(pacer_busy_percent(299, 1_000), Some(29));
        assert_eq!(pacer_busy_percent(300, 1_000), Some(30));
        assert_eq!(pacer_busy_percent(u64::MAX / 2, u64::MAX), Some(49));
        assert_eq!(pacer_busy_percent(u64::MAX, 1), Some(u64::MAX));
    }

    #[test]
    fn pacer_capacity_override_never_relaxes_clock_eligibility() {
        let of = |v: &str| pacer_places_of(Some(std::ffi::OsStr::new(v)));
        let default = PacerPlaces { most: 6 };
        assert_eq!(pacer_places_of(None), default);
        for asked in ["", "many", "-1"] {
            assert_eq!(of(asked), default, "{asked:?}");
        }
        for (asked, given) in [("0", 1), ("1", 1), ("8", 8), ("16", 16), ("99", 16)] {
            assert_eq!(of(asked), PacerPlaces { most: given }, "{asked:?}");
        }
    }

    #[test]
    fn job_workers_do_not_get_the_places_kept_for_sound_clocks() {
        static TAKEN: AtomicU32 = AtomicU32::new(0);
        let places = pacer_places_of(None);
        // The busy shares of a run's pacers in the order they asked: the last eight are workers.
        let asked = [0, 8, 1, 0, 0, 23, 22, 24, 24, 24, 19, 21, 19];
        let held = asked.map(|busy| PacerPlace::take(&TAKEN, places, busy));
        let got: Vec<u64> = asked.into_iter().zip(&held).filter(|(_, p)| p.is_some()).map(|(b, _)| b).collect();
        assert_eq!(got, [0, 1, 0, 0]);
        assert_eq!(TAKEN.load(Ordering::Relaxed), 4);
        drop(held);
        assert_eq!(TAKEN.load(Ordering::Relaxed), 0, "a thread that ends leaves its place");
        let asked_for = pacer_places_of(Some("8".as_ref()));
        assert!(PacerPlace::take(&TAKEN, asked_for, 5).is_none());
        assert!(PacerPlace::take(&TAKEN, asked_for, 20).is_none());
    }

    #[test]
    fn a_pacer_is_named_by_its_thread_and_where_it_started() {
        let (name, priority, start) = std::thread::Builder::new()
            .name("pacer test".to_owned())
            .spawn(who)
            .expect("a thread")
            .join()
            .expect("it ends");
        assert_eq!((name.as_str(), priority), ("pacer test", 0));
        assert_eq!(start, "outside the title");
        assert_eq!(start_text(0x1450, Some((0x1000, 0x1000))), "title+0x450");
        assert_eq!(start_text(0x2000, Some((0x1000, 0x1000))), "outside the title");
        assert_eq!(start_text(0x2000, None), "outside the title");
    }

    #[test]
    fn threads_that_ask_at_once_get_no_more_than_the_places() {
        static TAKEN: AtomicU32 = AtomicU32::new(0);
        let places = pacer_places_of(None);
        let start = std::sync::Barrier::new(12);
        std::thread::scope(|s| {
            let asked: Vec<_> = (0..12)
                .map(|_| {
                    s.spawn(|| {
                        start.wait();
                        PacerPlace::take(&TAKEN, places, 0)
                    })
                })
                .collect();
            let held: Vec<_> = asked.into_iter().filter_map(|t| t.join().expect("it ends")).collect();
            assert_eq!(held.len() as u32, places.most);
        });
        assert_eq!(TAKEN.load(Ordering::Relaxed), 0);
    }
}
