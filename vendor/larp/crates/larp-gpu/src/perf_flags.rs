//! Environment-variable feature flags for GPU CPU-overhead optimizations.
//! Most flags default ON (`<FLAG>=0` or `<FLAG>=off` disables them for A/B
//! testing without rebuilding); `LARP_OPT_DRAW_BIND`, `LARP_OPT_RECORD_PRIORITY`,
//! and `LARP_UPLOAD_SINGLEFLIGHT` are opt-in and default OFF.

use std::sync::OnceLock;

#[cfg(test)]
thread_local! {
    static OPT_RELEASE_HELD_OVERRIDE: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_opt_release_held_override<R>(on: bool, run: impl FnOnce() -> R) -> R {
    struct Restore(Option<bool>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OPT_RELEASE_HELD_OVERRIDE.with(|value| value.set(self.0));
        }
    }
    let previous = OPT_RELEASE_HELD_OVERRIDE.with(|value| value.replace(Some(on)));
    let _restore = Restore(previous);
    run()
}

#[inline]
pub(crate) fn env_bool(cell: &OnceLock<bool>, var: &str, label: &str) -> bool {
    *cell.get_or_init(|| {
        let on = flag_on(std::env::var_os(var).as_deref());
        tracing::info!(on, "perf: {label} ({var})");
        on
    })
}

/// Whether a flag's value leaves its optimization on: unset, or anything but
/// `0` / `off`. The value is trimmed first: `set LARP_OPT_COPY_BATCH=0 ` in a
/// `.cmd` keeps the space, and the switch must still turn the path off.
fn flag_on(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_none_or(|v| v != "0" && !v.eq_ignore_ascii_case("off"))
}

#[inline]
pub(crate) fn fast_heap_tables() -> bool {
    if let Some(on) = crate::ab::pick("LARP_FAST_HEAP_TABLES") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_FAST_HEAP_TABLES", "fast heap table cache")
}

#[inline]
pub(crate) fn opt_copy_batch() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_COPY_BATCH", "copy-upload batching & coalescing")
}

/// Whether pinned upload-ring arena misses are coalesced (opt-in; default off).
#[inline]
pub(crate) fn upload_singleflight() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = upload_singleflight_value(
            std::env::var_os("LARP_UPLOAD_SINGLEFLIGHT").as_deref(),
        );
        tracing::info!(on, "perf: single-maker coalescing for pinned upload arenas (LARP_UPLOAD_SINGLEFLIGHT)");
        on
    })
}

fn upload_singleflight_value(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_UPLOAD_SINGLEFLIGHT", value).unwrap_or(false)
}

#[inline]
pub(crate) fn opt_view_mirror() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_VIEW_MIRROR", "descriptor view mirror fast path")
}

#[inline]
pub(crate) fn opt_list_reuse() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_LIST_REUSE", "command-list reset/recycle fast path")
}

/// Whether textures, copies of title memory, ray tracing's structures and the
/// space of streamed buffers the title let go wait for the lists recorded by
/// then as well as for the submissions running (`LARP_HOLD_FREED`,
/// `crate::host::retire_held`, `crate::pieces`). On
/// for AMD cards unless said otherwise: there a list that names such memory
/// after it is freed faults and the device is removed, and the card's
/// removal reports named freed textures and heaps.
pub(crate) fn hold_freed() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    if let Some(&on) = ON.get() {
        return on;
    }
    let asked = larp_core::switch::asked_in("LARP_HOLD_FREED", std::env::var_os("LARP_HOLD_FREED").as_deref());
    // The card is known once the host device is made. Before that nothing was
    // submitted, and the answer is not kept.
    let Some(host) = crate::host::host_if_initialized() else { return asked.unwrap_or(false) };
    *ON.get_or_init(|| {
        let on = asked.unwrap_or(host.is_amd());
        tracing::info!(on, "freed textures, copies and structures wait for the lists recorded before (LARP_HOLD_FREED)");
        on
    })
}

/// Whether a list the title closed and does not submit stops holding what is
/// let go of after a while (`crate::descriptor::stage`, "Lists given up").
#[inline]
pub(crate) fn give_up_lists() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_GIVE_UP_LISTS", "freed memory does not wait for ever for a list closed and not submitted")
}

#[inline]
pub(crate) fn opt_release_held() -> bool {
    #[cfg(test)]
    if let Some(on) = OPT_RELEASE_HELD_OVERRIDE.with(std::cell::Cell::get) {
        return on;
    }
    if let Some(on) = crate::ab::pick("LARP_OPT_RELEASE_HELD") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "LARP_OPT_RELEASE_HELD",
        "non-blocking release_held + bounded COM reaper",
    )
}

/// Whether to install the title's native fence wait detour on supported builds.
pub fn opt_fence_wait() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_FENCE_WAIT", "title fence wait")
}

#[inline]
pub(crate) fn opt_skip_untouched_lists() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "LARP_OPT_SKIP_UNTOUCHED_LISTS",
        "skip submitting untouched title command lists",
    )
}

/// Enables draw/descriptor bind fast paths (`LARP_OPT_DRAW_BIND`, default off).
/// Adapted from `Androtim--MiniVI` (`c021cd18`, GPL-3.0-or-later).
#[inline]
pub(crate) fn opt_draw_bind() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = opt_draw_bind_value(std::env::var_os("LARP_OPT_DRAW_BIND").as_deref());
        tracing::info!(on, "perf: draw/descriptor bind fast paths (LARP_OPT_DRAW_BIND)");
        on
    })
}

/// Parses `LARP_OPT_DRAW_BIND` through the shared switch parser:
/// `1`/`on`/`true`/`yes` enables; `0`/`off`/`false`/`no`, unset, empty,
/// or an unrecognized value (with a warning) keeps it off.
fn opt_draw_bind_value(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_OPT_DRAW_BIND", value).unwrap_or(false)
}

/// Whether a bind of the render targets the list has already is left out
/// (`LARP_SKIP_REPEATED_TARGETS`, opt-in; `crate::draw`).
#[inline]
pub(crate) fn skip_repeated_targets() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let name = "LARP_SKIP_REPEATED_TARGETS";
        let on = larp_core::switch::asked_in(name, std::env::var_os(name).as_deref()).unwrap_or(false);
        tracing::info!(on, "perf: repeated render target binds left out ({name})");
        on
    })
}

/// `LARP_OPT_RECORD_PRIORITY` is opt-in. Mode 1 (`1` or `on`) raises the
/// title's recording threads to `THREAD_PRIORITY_HIGHEST`. Mode 2 (`ab`)
/// switches that at every frame-rate line. `auto` picks 1 or 0 once
/// ([`record_priority_auto`]). Mode 0 (the default) leaves them alone.
///
/// Windows only, as the docs say: off Windows the setting is not read here
/// at all and every reader reports 0, so raising the threads and the `ab`
/// line are silent no-ops.
pub(crate) fn opt_record_priority() -> u8 {
    #[cfg(windows)]
    {
        *RECORD_PRIORITY.get_or_init(|| {
            let mode = record_priority_mode(std::env::var_os("LARP_OPT_RECORD_PRIORITY").as_deref(), || {
                record_priority_auto(
                    larp_core::processors::title_logical(),
                    crate::host::on_wine(),
                    crate::list::thin_requested(),
                )
            });
            if let Some(what) = record_priority_text(mode) {
                tracing::info!(mode, "perf: {what} (LARP_OPT_RECORD_PRIORITY)");
            }
            mode
        })
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// [`opt_record_priority`]'s mode, read once.
#[cfg(windows)]
static RECORD_PRIORITY: OnceLock<u8> = OnceLock::new();

/// [`opt_record_priority`]'s mode if it has been read (at the first reset of
/// a title list), else 0, without reading it: a report line asks this and
/// says nothing of the setting before the title has recorded anything.
/// Off Windows this is 0 without reading, like [`opt_record_priority`].
pub(crate) fn record_priority_if_read() -> u8 {
    #[cfg(windows)]
    {
        RECORD_PRIORITY.get().copied().unwrap_or(0)
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// The fewest eligible title processors on which `auto` raises the recording
/// threads. With fewer, what they gain is taken from threads the same frame
/// waits for.
#[cfg(any(windows, test))]
const RECORD_PRIORITY_FROM: u32 = 12;

/// Use the request for deferred lists, even before the workers start.
/// Adaptive trials can hand translation back to them after this one-time choice.
#[cfg(any(windows, test))]
fn record_priority_auto(processors: u32, wine: bool, deferred: bool) -> bool {
    let raised = !deferred && !wine && processors >= RECORD_PRIORITY_FROM;
    if !raised {
        tracing::info!(
            processors,
            wine,
            deferred,
            "perf: title recording threads keep the title's own priority here (LARP_OPT_RECORD_PRIORITY=auto)"
        );
    }
    raised
}

/// The mode a value of `LARP_OPT_RECORD_PRIORITY` asks for, through the
/// shared switch parser (`larp_core::switch::word_in`): the listed words
/// (`0`, `off`, `1`, `on`, `ab`, case-insensitive, padding ignored) map to
/// 0/0/1/1/2. Only `auto` checks eligibility. Unset or empty is 0, and
/// any other spelling warns and is 0.
/// See [`opt_record_priority`]. Compiled where it is used: Windows builds
/// read it; tests anywhere exercise the parser (off Windows no reader calls
/// it, so a non-Windows build without tests would leave it dead).
#[cfg(any(windows, test))]
fn record_priority_mode(value: Option<&std::ffi::OsStr>, auto: impl FnOnce() -> bool) -> u8 {
    match larp_core::switch::word_in(
        "LARP_OPT_RECORD_PRIORITY",
        value,
        &["0", "off", "1", "on", "ab", "auto"],
    ) {
        Some("1" | "on") => 1,
        Some("auto") => u8::from(auto()),
        Some("ab") => 2,
        _ => 0,
    }
}

/// What a [`record_priority_mode`] does, for its line at the first read:
/// none for 0, which leaves the threads as the title made them, so a run
/// without the setting says nothing of a priority it never set.
#[cfg(any(windows, test))]
fn record_priority_text(mode: u8) -> Option<&'static str> {
    match mode {
        1 => Some("title recording threads at HIGHEST priority"),
        2 => Some("title recording threads priority switched at every frame-rate line (ab)"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::flag_on;
    use std::ffi::OsStr;

    #[test]
    fn unset_or_other_values_leave_the_optimization_on() {
        assert!(flag_on(None));
        assert!(flag_on(Some(OsStr::new("1"))));
        assert!(flag_on(Some(OsStr::new("on"))));
        assert!(flag_on(Some(OsStr::new(""))));
    }

    #[test]
    fn zero_or_off_turn_it_off_even_with_spaces() {
        for v in ["0", "off", "OFF", "Off", "0 ", " 0", "off ", "\t0\r\n"] {
            assert!(
                !flag_on(Some(OsStr::new(v))),
                "{v:?} should turn the flag off"
            );
        }
    }

    #[test]
    fn upload_singleflight_is_opt_in_and_defaults_off() {
        use super::upload_singleflight_value;

        for (value, expected) in [
            (None, false),
            (Some(""), false),
            (Some("0"), false),
            (Some("off"), false),
            (Some("false"), false),
            (Some("no"), false),
            (Some("1"), true),
            (Some("on"), true),
            (Some("true"), true),
            (Some("yes"), true),
            (Some("2"), false),
            (Some("garbage"), false),
        ] {
            assert_eq!(
                upload_singleflight_value(value.map(OsStr::new)),
                expected,
                "{value:?}"
            );
        }
    }

    fn record_priority_mode(value: Option<&OsStr>) -> u8 {
        super::record_priority_mode(value, || panic!("only `auto` asks the PC"))
    }

    #[test]
    fn record_priority_auto_checks_placement_wine_and_deferred_lists() {
        for (processors, wine, mode) in [
            (0, false, 0), (4, false, 0), (8, false, 0), (11, false, 0),
            (12, false, 1), (16, false, 1), (32, false, 1), (12, true, 0),
        ] {
            for word in ["auto", " AUTO "] {
                let read = |deferred| super::record_priority_mode(Some(OsStr::new(word)), || {
                    super::record_priority_auto(processors, wine, deferred)
                });
                assert_eq!(read(false), mode, "{word:?} on {processors} processors, wine {wine}");
                assert_eq!(read(true), 0, "{word:?} with deferred lists on {processors} processors");
            }
        }
    }

    #[test]
    fn record_priority_is_opt_in() {
        for (v, mode) in [
            (None, 0),
            (Some(""), 0),
            (Some("0"), 0),
            (Some("off"), 0),
            (Some("yes"), 0),
            (Some("1"), 1),
            (Some(" on "), 1),
            (Some("ON"), 1),
            (Some("ab"), 2),
            (Some("AB\r\n"), 2),
        ] {
            assert_eq!(record_priority_mode(v.map(std::ffi::OsStr::new)), mode, "{v:?}");
        }
    }

    #[test]
    fn record_priority_says_what_each_mode_does() {
        use super::record_priority_text;
        let text = |v: &str| record_priority_text(record_priority_mode(Some(OsStr::new(v))));
        // Off: the threads keep the title's priority, so no line claims one.
        for v in ["0", "off", ""] {
            assert_eq!(text(v), None, "{v:?} sets no priority and says none");
        }
        assert_eq!(record_priority_text(0), None);
        let on = text("on").expect("mode 1 says what it sets");
        assert!(on.contains("HIGHEST"), "mode 1 names the priority: {on:?}");
        let ab = text("ab").expect("mode 2 says what it does");
        assert!(ab.contains("every frame-rate line"), "mode 2 says it switches: {ab:?}");
        assert_ne!(on, ab, "the two modes say different things");
    }

    #[test]
    fn opt_draw_bind_flag_defaults_off_and_parses_opt_in() {
        use super::opt_draw_bind_value;

        assert!(!opt_draw_bind_value(None));
        for off in ["", " ", "\"\"", "0", " 0 ", "off", "OFF", "false", "no", "\"0\"", "\t0\r\n"] {
            assert!(!opt_draw_bind_value(Some(OsStr::new(off))), "{off:?} should stay off");
        }
        for unknown in ["2", "garbage", "ab"] {
            assert!(
                !opt_draw_bind_value(Some(OsStr::new(unknown))),
                "{unknown:?} should keep default off"
            );
        }
        for on in ["1", " 1 ", "on", "ON", "true", "TRUE", "yes", "YES", "\"1\"", "1\r\n"] {
            assert!(opt_draw_bind_value(Some(OsStr::new(on))), "{on:?} should opt in");
        }
        assert!(flag_on(None));
    }
}

/// `LARP_UPLOAD_PRERESERVE` read: the number of heaps it asks for, and whether
/// the value was not understood (to be said once). A number is that many heaps,
/// and one over 16 is 16 (the most the flag documents); `0`, `off` and an empty
/// value are none; only the words `on`, `true` and `yes` (any case) are 6, the
/// value the flag has always meant when it is a switch; anything else is none,
/// warned: `-1`, `1.5`, `0x6` and `abc` are not numbers of this flag, and a typo
/// must not cost 6 heaps of the user's memory.
fn parse_prereserve(v: &str) -> (usize, bool) {
    let v = v.trim();
    match v.parse::<usize>() {
        Ok(n) => (n.min(16), false),
        Err(_) if v.is_empty() || v.eq_ignore_ascii_case("off") => (0, false),
        Err(_) if ["on", "true", "yes"].iter().any(|w| v.eq_ignore_ascii_case(w)) => (6, false),
        Err(_) => (0, true),
    }
}

/// `LARP_UPLOAD_PRERESERVE=N` (off by default): N heaps, 1 to 16 (`=1` is one
/// heap, not "on"; over 16 is 16); `0` and `off` are none; the words `on`,
/// `true` and `yes` read as 6, and so does nothing else ([`parse_prereserve`]).
/// N heaps of upload memory are made when the host starts, and `put_back` never
/// releases one while that leaves fewer than N, so no `CreateHeap` of 128 MiB
/// (50 to 80 ms in the queue) falls in the middle of a scene.
#[inline]
pub(crate) fn upload_prereserve() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| {
        // Night Drive default: 6 heaps (768 MiB of upload memory held for the run),
        // which is what #3662 ships. The PR itself defaults to 0 so that its A/B can
        // measure the difference; we would rather deliver the fix. `LARP_UPLOAD_PRERESERVE=0`
        // restores the old behaviour.
        let set = std::env::var("LARP_UPLOAD_PRERESERVE").unwrap_or_default();
        let v = if set.trim().is_empty() { "6".to_string() } else { set };
        let (n, bad) = parse_prereserve(&v);
        if bad {
            tracing::warn!(value = %v, "LARP_UPLOAD_PRERESERVE is not a number of heaps: pre-reserving is off");
        }
        n
    })
}
