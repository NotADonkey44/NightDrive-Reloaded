//! NVIDIA DLSS or AMD FSR in place of the title's FidelityFX upscaler
//! (on by default; `LARP_UPSCALER=off` leaves the title as it is).
//!
//! The title calls FidelityFX through four imports of
//! `amd_fidelityfx_loader_xbox.dll`; `apps/larp` puts [`create_context`],
//! [`destroy_context`], [`query`] and [`dispatch`] in their slots, so the
//! console's FidelityFX code never runs. The descriptions are FidelityFX's
//! public API (`ffx_api.h`, `ffx_upscale.h`): a context is an object of
//! ours, made for DLSS or for FSR ([`crate::fsr`]) as the upscaler taken
//! when the title makes it. On a DLSS context the jitter queries are
//! answered as FSR answers them, and a dispatch is a DLSS evaluation
//! recorded into the title's host list where the dispatch stands; on an
//! FSR context both are AMD's runtime's. The title picks the FidelityFX path
//! only on a Series S; `apps/larp` detours its pick, after [`prepare`]
//! or [`crate::fsr::prepare`] said one of the two is ready.
//!
//! On a DLSS context, ray reconstruction ([`crate::rr`]) may stand in for
//! super resolution: a second NGX feature beside it, fed guides made from
//! the title's G-buffer. A frame it cannot be given guides for, or fails at,
//! is super resolution's, in the same dispatch.
//!
//! DittoSR ([`DITTO`]) is a third answer, on the FSR path with its own
//! FidelityFX runtime ([`crate::ffx::Library::Ditto`]). Intel's XeSS
//! ([`XESS`]) is a fourth, with a path of its own ([`crate::xess`]); it
//! answers only where it is asked for by name, and its library is loaded
//! when it first is.
//!
//! Which upscaler answers (the title's own, DLSS or FSR), and at what part
//! of the output size the title renders for DLSS or FSR, is asked for at any
//! time ([`ask_upscaler`], [`ask_scale`]: the layer's settings) and taken up
//! where the title takes up its own
//! settings: at its start and at its frame reset, which makes the
//! render-size targets, the upscaler and its context again from sizes it
//! asks for anew: every reset
//! destroys the title's FidelityFX context and makes it again (its callback
//! 18, "FidelityFX upscaler (FSR)"), so a change between DLSS and FSR is
//! a context of the other kind. The reset's
//! callback that sets those sizes is detoured ([`resetting`]) and what is
//! asked is taken there, so every size the reset reads is the new one and
//! none read before it is; outside a reset the title is answered as it was
//! at the last. A change asks the title for the reset by the request its
//! own settings raise, on the title's render thread as it begins a frame
//! ([`render_frame_begins`]). The thread matters: the render thread tests
//! the request twice at a frame's end, before and after it lets the update
//! thread go on. A reset found at the first test runs while the update
//! thread waits; one found only at the second runs while the update thread
//! builds the next frame, which is then recorded with pointers the reset
//! freed (the cascade shadows' shader instance, for one). Raised on the
//! render thread at its frame's begin, the request is there at the first test,
//! and not before the reset can run to its end ([`crate::framereset`]).
//!
//! NGX is called by function pointer from the driver's core library
//! (`_nvngx.dll`), not linked: nothing of NVIDIA's is part of this program.
//! Its parameter maps are a C++ interface, called through its table of
//! virtual functions, whose layout is checked at start ([`Layout`]).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

use crate::object::This;

/// The title's upscaler is answered by DLSS or FSR where the host has one
/// (checked when the title loads; with neither, the title keeps its own).
/// `LARP_UPSCALER=off` (or `0`, its number) leaves the title's own, unhooked.
pub fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| wanted_for(std::env::var("LARP_UPSCALER").ok().as_deref()))
}

/// [`wanted`] for the variable's value: every value but `off` or `0`, the
/// settings' off by its text or its number (`larp_hle::settings`).
fn wanted_for(value: Option<&str>) -> bool {
    value.is_none_or(|v| {
        let v = v.trim();
        !(v.eq_ignore_ascii_case("off") || v == "0")
    })
}

#[cfg(test)]
mod waits_for_start_tests {
    use super::waits_for_start_on;

    #[test]
    fn a_change_waits_on_amd_cards_under_windows_unless_asked() {
        assert!(waits_for_start_on(None, true, false));
        assert!(!waits_for_start_on(None, true, true), "Wine's driver is another");
        assert!(!waits_for_start_on(None, false, false));
        for (amd, wine) in [(true, false), (true, true), (false, false)] {
            assert!(!waits_for_start_on(Some(true), amd, wine));
            assert!(waits_for_start_on(Some(false), amd, wine));
        }
    }
}

#[cfg(test)]
mod wanted_tests {
    use super::wanted_for;

    #[test]
    fn upscaler_off_by_text_or_number_is_unhooked() {
        assert!(wanted_for(None));
        for off in ["off", " OFF ", "0", " 0 "] {
            assert!(!wanted_for(Some(off)), "{off:?}");
        }
        for on in ["dlss", "fsr", "dittosr", "xess", "1", "2", "3", "4", ""] {
            assert!(wanted_for(Some(on)), "{on:?}");
        }
    }
}

/// The upscalers: the title's own (TAA2), DLSS, FSR.
pub const OWN: u32 = 0;
pub const DLSS: u32 = 1;
pub const FSR: u32 = 2;
pub const DITTO: u32 = 3;
/// Intel's XeSS ([`crate::xess`]).
pub const XESS: u32 = 4;
/// Asked for: the default ([`ask_upscaler`]).
const DEFAULT: u32 = u32::MAX;

/// What is asked for: the upscaler, and the render size as a part of the
/// output size (an `f32`'s bits).
static ASKED_UPSCALER: AtomicU32 = AtomicU32::new(DEFAULT);
static ASKED_SCALE: AtomicU32 = AtomicU32::new(0x3F00_0000);

/// What the title is answered with: the scale's bits, the upscaler above
/// them ([`UPSCALER_SHIFT`]); nothing until the title first asks.
static TAKEN: AtomicU64 = AtomicU64::new(NOT_TAKEN);
const NOT_TAKEN: u64 = u64::MAX;
const UPSCALER_SHIFT: u32 = 32;

/// Why DLSS, FSR, DittoSR and XeSS, by their number less one, cannot answer
/// in this run.
static MISSING: [OnceLock<String>; 4] = [const { OnceLock::new() }; 4];

/// NGX refused to make super resolution's feature ([`refused_for_run`]):
/// DLSS answers no more in this run, and [`MISSING`] has why.
static DLSS_REFUSED: AtomicBool = AtomicBool::new(false);

/// XeSS was given up ([`xess_refused`]): it answers no more in this run,
/// and [`MISSING`] has why.
static XESS_REFUSED: AtomicBool = AtomicBool::new(false);

/// NGX made super resolution's feature at least once in this run.
static SR_MADE: AtomicBool = AtomicBool::new(false);

/// The title's request for its frame reset (`g_frame_reset_request`, a
/// byte), as an address; 0 where the reset is not hooked, and what is asked
/// later than the start is then for the next start.
static RESET_REQUEST: AtomicUsize = AtomicUsize::new(0);

/// The title's render thread tells its frames' begins
/// ([`render_frame_begins`]); without them the request is not raised.
static RENDER_THREAD: AtomicBool = AtomicBool::new(false);

/// Why neither DLSS nor FSR answers in this run, where neither can.
static NOT_USED: OnceLock<String> = OnceLock::new();

/// Whether `upscaler` can answer in this run.
fn ready(upscaler: u32) -> bool {
    match upscaler {
        DLSS => NGX.get().is_some() && !DLSS_REFUSED.load(Relaxed),
        FSR => crate::fsr::ready(crate::ffx::Library::Amd),
        DITTO => crate::fsr::ready(crate::ffx::Library::Ditto),
        XESS => crate::xess::ready() && !XESS_REFUSED.load(Relaxed),
        _ => true,
    }
}

fn name(upscaler: u32) -> &'static str {
    match upscaler {
        DLSS => "DLSS",
        FSR => "FSR",
        DITTO => "DittoSR",
        XESS => "XeSS",
        _ => "the title's own",
    }
}

/// The upscaler of what is asked or taken.
fn upscaler_of(taken: u64) -> u32 {
    (taken >> UPSCALER_SHIFT) as u32
}

/// The upscaler asked for, as it can answer: the default is DLSS where it
/// is ready, else FSR where it is, else the title's own; one asked that is
/// not ready leaves the title's own ([`status`] says why).
pub fn asked_upscaler() -> u32 {
    answering(ASKED_UPSCALER.load(Relaxed), ready)
}

fn answering(asked: u32, ready: impl Fn(u32) -> bool) -> u32 {
    match asked {
        DEFAULT => [DLSS, FSR].into_iter().find(|&u| ready(u)).unwrap_or(OWN),
        u if ready(u) => u,
        _ => OWN,
    }
}

fn asked_for() -> u64 {
    u64::from(ASKED_SCALE.load(Relaxed)) | u64::from(asked_upscaler()) << UPSCALER_SHIFT
}

/// Asks for an upscaler: [`OWN`], [`DLSS`], [`FSR`], [`DITTO`] or [`XESS`];
/// `None` (or any other number) for the default. From any thread, taken at
/// the title's frame reset (module comment). XeSS's library is loaded the
/// first time XeSS is asked for: a run that never asks loads nothing of it.
pub fn ask_upscaler(which: Option<u32>) {
    let which = which.filter(|w| matches!(*w, OWN | DLSS | FSR | DITTO | XESS)).unwrap_or(DEFAULT);
    if which == XESS {
        static ASKED: std::sync::Once = std::sync::Once::new();
        ASKED.call_once(|| match crate::xess::prepare() {
            Ok(line) => tracing::info!("upscaler: {line}, asked for by the settings"),
            Err(why) => {
                tracing::warn!("upscaler: XeSS is asked for and not there: {why}; the title's own upscaler answers");
                missing(XESS, &why);
            }
        });
    }
    ASKED_UPSCALER.store(which, Relaxed);
    crate::rr::on_upscaler_changed();
}

/// `upscaler` ([`DLSS`], [`FSR`], [`DITTO`] or [`XESS`]) cannot answer in
/// this run: why, for [`status`]. The first reason given stays.
pub fn missing(upscaler: u32, why: &str) {
    if let Some(slot) = upscaler.checked_sub(1).and_then(|i| MISSING.get(i as usize)) {
        let _ = slot.set(why.to_owned());
    }
}

/// Whether NGX's `result` for the making of a feature of `kind` ends DLSS for
/// this run: a dispatch it refuses gets a plain enlargement ([`enlarge`]), so
/// the upscaler asked for next takes over ([`answering`]) at the title's frame
/// reset, which [`render_frame_begins`] raises.
///
/// Only the results whose meaning ([`result_name`]) is the system, the driver or
/// the feature library, which no other request changes. Any other may be of this
/// request alone (its sizes, its mode, the card memory of the moment): the slot
/// keeps that shape as refused ([`find_or_make`]) and the next shape asks NGX
/// again. `made`: super resolution was made in this run, so its library is there
/// and a failed initialisation is of the request too. Super resolution answers
/// where ray reconstruction is refused.
fn refused_for_run(kind: FeatureKind, result: u32, made: bool) -> bool {
    const FEATURE_NOT_SUPPORTED: u32 = 0xBAD0_0001;
    const UNABLE_TO_INITIALIZE_FEATURE: u32 = 0xBAD0_000B;
    const OUT_OF_DATE: u32 = 0xBAD0_000C;
    const DENIED: u32 = 0xBAD0_0011;
    const NOT_IMPLEMENTED: u32 = 0xBAD0_0012;
    kind == FeatureKind::SuperResolution
        && match result {
            FEATURE_NOT_SUPPORTED | OUT_OF_DATE | DENIED | NOT_IMPLEMENTED => true,
            UNABLE_TO_INITIALIZE_FEATURE => !made,
            _ => false,
        }
}

/// NGX refused super resolution with `result`: [`ready`] says so from here
/// on.
fn dlss_refused(result: u32) {
    // (The reason first: `status` reads it once the other is set.)
    missing(DLSS, &result_text(result));
    if !DLSS_REFUSED.swap(true, Relaxed) {
        tracing::warn!(
            result = %result_text(result),
            instead = name(asked_upscaler()),
            live = live(),
            "DLSS: NGX refuses the feature; another upscaler answers from the title's next frame reset \
             (not live: DLSS stays until the end of this run)"
        );
    }
}

/// XeSS failed in a way that ends it for this run (`crate::xess`, "Lifetime
/// and failures"): [`ready`] says so from here on, so the title's own
/// upscaler takes over ([`answering`]) at the title's frame reset, which
/// [`render_frame_begins`] raises, and [`status`] says why.
pub(crate) fn xess_refused(why: &str) {
    // (The reason first: `status` reads it once the other is set.)
    missing(XESS, why);
    if !XESS_REFUSED.swap(true, Relaxed) {
        tracing::warn!(
            why,
            instead = name(asked_upscaler()),
            live = live() && !waits_for_start(),
            "XeSS: unavailable for this run, trying plain enlargement until the next frame reset. Choose another upscaler if needed (said once)"
        );
    }
}

/// Why `upscaler` cannot answer in this run, where [`missing`] was told.
pub(crate) fn why_missing(upscaler: u32) -> Option<&'static str> {
    MISSING.get(upscaler.checked_sub(1)? as usize)?.get().map(String::as_str)
}

/// Asks for a render size of `scale` of the output size (to the title's
/// grid: [`render_size`]); from any thread, taken at the title's frame
/// reset.
pub fn ask_scale(scale: f64) {
    ASKED_SCALE.store((scale as f32).to_bits(), Relaxed);
}

/// The title's frame reset is hooked ([`resetting`] is called from it) and
/// its request is the byte at `request`.
pub fn reset_hooked(request: usize) {
    RESET_REQUEST.store(request, Relaxed);
}

/// The begin of the render thread's frames is hooked
/// ([`render_frame_begins`] is called from it).
pub fn render_thread_hooked() {
    RENDER_THREAD.store(true, Relaxed);
}

/// Neither DLSS nor FSR can answer in this run: why, for [`status`].
pub fn not_used(why: &str) {
    let _ = NOT_USED.set(why.to_owned());
}

/// What is asked for is taken while the title runs.
pub fn live() -> bool {
    NOT_USED.get().is_none() && RESET_REQUEST.load(Relaxed) != 0 && RENDER_THREAD.load(Relaxed)
}

/// Whether an upscaler or render size chosen while playing waits for the next
/// start (`LARP_UPSCALER_LIVE`): unless said otherwise on AMD cards under
/// Windows, where every run on record that changed one lost the device two to
/// five seconds after the title's frame reset.
pub fn waits_for_start() -> bool {
    static ASKED: OnceLock<Option<bool>> = OnceLock::new();
    let asked = *ASKED.get_or_init(|| larp_core::switch::asked("LARP_UPSCALER_LIVE"));
    let amd = crate::host::host_if_initialized().is_some_and(|h| h.is_amd());
    waits_for_start_on(asked, amd, crate::host::on_wine())
}

fn waits_for_start_on(live: Option<bool>, amd: bool, wine: bool) -> bool {
    !live.unwrap_or(!amd || wine)
}

// A provider error must not force a live switch where the same change
// from the menu would wait for restart (device loss on Windows AMD).
fn defer_xess_reset(taken: u64, asked: u32, refused: bool, waits: impl FnOnce() -> bool) -> bool {
    upscaler_of(taken) == XESS && asked == XESS && refused && waits()
}

#[test]
fn a_refused_xess_respects_the_live_switch_policy() {
    let taken = u64::from(XESS) << UPSCALER_SHIFT;
    assert!(defer_xess_reset(taken, XESS, true, || waits_for_start_on(None, true, false)));
    assert!(!defer_xess_reset(taken, XESS, true, || waits_for_start_on(None, true, true)));
    assert!(!defer_xess_reset(taken, XESS, false, || true));
    assert!(!defer_xess_reset(taken, FSR, true, || true));
    assert!(!defer_xess_reset(u64::from(FSR) << UPSCALER_SHIFT, XESS, true, || true));
}

/// A refusal lasts only for this run. Without a live switch the next
/// launch tries the requested provider again, so promise no fallback there.
fn retries_on_start(asked: u32, taken: u64, live: bool, dlss_refused: bool, xess_refused: bool) -> bool {
    !live
        && taken != NOT_TAKEN
        && upscaler_of(taken) == asked
        && ((asked == DLSS && dlss_refused) || (asked == XESS && xess_refused))
}

#[test]
fn a_refused_xess_is_retried_at_start_unless_the_player_switched() {
    let taken = u64::from(XESS) << UPSCALER_SHIFT;
    assert!(retries_on_start(XESS, taken, false, false, true));
    assert!(!retries_on_start(XESS, taken, true, false, true));
    assert!(!retries_on_start(FSR, taken, false, false, true));
    assert!(!retries_on_start(XESS, taken, false, true, false));
    assert!(retries_on_start(DLSS, u64::from(DLSS) << UPSCALER_SHIFT, false, true, false));
}

/// For the settings menu: how the upscaler stands against what was asked
/// for: which answers (and FSR's version), why one asked is not there, or
/// when what is asked is taken; empty with nothing to say.
pub fn status() -> String {
    if let Some(why) = NOT_USED.get() {
        // Even without the bundled providers, show the reason for an explicit XeSS choice.
        if ASKED_UPSCALER.load(Relaxed) == XESS && let Some(reason) = why_missing(XESS) {
            return larp_core::i18n::format("status.upscaler_missing", &[&name(XESS), &reason]);
        }
        return larp_core::i18n::format("status.not_there", &[why]);
    }
    let mut said = Vec::new();
    let refused = DLSS_REFUSED.load(Relaxed);
    let asked = match ASKED_UPSCALER.load(Relaxed) {
        // (The default is DLSS until it is refused.)
        DEFAULT if refused => DLSS,
        asked => asked,
    };
    if matches!(asked, DLSS | FSR | DITTO | XESS) && !ready(asked) {
        let why = MISSING[asked as usize - 1]
            .get()
            .map(String::as_str)
            .unwrap_or_else(|| larp_core::i18n::text("status.not_readied"));
        said.push(larp_core::i18n::format("status.upscaler_missing", &[&name(asked), &why]));
    }
    match TAKEN.load(Relaxed) {
        taken if defer_xess_reset(taken, asked, XESS_REFUSED.load(Relaxed), waits_for_start)
            || retries_on_start(asked, taken, live(), refused, XESS_REFUSED.load(Relaxed)) => {}
        taken if taken != NOT_TAKEN && taken != asked_for() => {
            let key = if live() { "status.waits_frame_reset" } else { "status.taken_next_start" };
            said.push(larp_core::i18n::text(key).to_owned());
        }
        taken => match upscaler_of(if taken == NOT_TAKEN { asked_for() } else { taken }) {
            DLSS => said.push(larp_core::i18n::text("status.dlss_answers").to_owned()),
            DITTO => said.push(match crate::fsr::version(crate::ffx::Library::Ditto) {
                Some(v) => larp_core::i18n::format("status.ditto_version_answers", &[&v]),
                None => larp_core::i18n::text("status.ditto_answers").to_owned(),
            }),
            FSR => said.push(match crate::fsr::version(crate::ffx::Library::Amd) {
                Some(v) => larp_core::i18n::format("status.fsr_version_answers", &[&v]),
                None => larp_core::i18n::text("status.fsr_answers").to_owned(),
            }),
            XESS => said.push(match crate::xess::version() {
                Some(v) => larp_core::i18n::format("status.xess_version_answers", &[&v]),
                None => larp_core::i18n::text("status.xess_answers").to_owned(),
            }),
            _ => {}
        },
    }
    said.join(" ")
}

/// What the title is answered with: at its first question what is asked,
/// from then on what its last frame reset took ([`resetting`]).
fn taken() -> u64 {
    let asked = asked_for();
    match TAKEN.compare_exchange(NOT_TAKEN, asked, Relaxed, Relaxed) {
        Ok(_) => asked,
        Err(taken) => taken,
    }
}

/// The title's render thread begins a frame: while what is asked is not
/// what the title was answered with, its request for the frame reset is
/// raised, here and on this thread so that the frame's end finds it at its
/// first test (module comment), and at every frame until the reset has
/// taken it. A change of the title's own settings that waits for the reset is
/// asked for here too ([`crate::framereset`]).
pub fn render_frame_begins() {
    let request = RESET_REQUEST.load(Relaxed);
    let taken = TAKEN.load(Relaxed);
    let asked = request != 0
        && taken != NOT_TAKEN
        && (taken != asked_for() || own_scale_pending(upscaler_of(taken)))
        && !defer_xess_reset(taken, ASKED_UPSCALER.load(Relaxed), XESS_REFUSED.load(Relaxed), waits_for_start);
    if !crate::framereset::frame_begins(asked) && asked {
        // SAFETY: the title's global in its mapped image, a byte its own
        // code sets to 1 (`frame_reset_request`) and reads on its update
        // and render threads.
        unsafe { (request as *mut u8).write_volatile(1) };
    }
}

/// The upscaler that answers as the title was last told, or as asked
/// before it was told anything (for the settings menu): [`OWN`], [`DLSS`]
/// or [`FSR`].
pub(crate) fn upscaler() -> u32 {
    upscaler_of(match TAKEN.load(Relaxed) {
        NOT_TAKEN => asked_for(),
        taken => taken,
    })
}

/// DLSS or FSR answers as the title was last told, or as asked before it
/// was told anything (for the settings menu).
pub(crate) fn on() -> bool {
    upscaler() != OWN
}

/// Active DLSS render scale (`render / output`) without mutating `TAKEN`, or
/// `None` when DLSS is not answering (including FSR / Ditto / title TAA2).
pub(crate) fn dlss_scale() -> Option<f32> {
    scale_while(DLSS)
}

/// [`dlss_scale`] for XeSS, which asks for the same mip bias as DLSS,
/// `log2(render / output)` (Intel's XeSS-SR developer guide, "Mip Bias").
pub(crate) fn xess_scale() -> Option<f32> {
    scale_while(XESS)
}

fn scale_while(upscaler: u32) -> Option<f32> {
    if !wanted() || NOT_USED.get().is_some() {
        return None;
    }
    let entry = match TAKEN.load(Relaxed) {
        NOT_TAKEN => asked_for(),
        taken => taken,
    };
    (upscaler_of(entry) == upscaler).then(|| f32::from_bits(entry as u32))
}

/// The title's frame reset is about to set its output and render size, the
/// first thing it makes again: what is asked is taken from here on.
pub fn resetting() {
    crate::slotfree::frame_reset();
    // The reset makes the G-buffer's targets again: a pass drawn before it
    // names textures that are gone.
    crate::rr::reset_guides(None);
    OWN_TAKEN.store(OWN_SCALE.load(Relaxed), Relaxed);
    let asked = asked_for();
    let was = TAKEN.swap(asked, Relaxed);
    crate::rr::on_upscaler_changed();
    if was != asked {
        tracing::info!(
            upscaler = name(upscaler_of(asked)),
            scale = f32::from_bits(asked as u32),
            "upscaler: the settings' choice taken at the title's frame reset"
        );
    }
}

/// DLSS or FSR answers in place of the title's own upscaler (for the
/// detour of its pick): the layer answers the title's FidelityFX path.
pub fn answers() -> bool {
    wanted() && NOT_USED.get().is_none() && upscaler_of(taken()) != OWN
}

/// Whether DLSS, FSR, DittoSR or XeSS is requested for the title, before its next reset.
pub fn external_requested() -> bool {
    external_requested_if(ready)
}

/// [`external_requested`], with `ready` saying which upscalers can answer: a test has none loaded.
pub fn external_requested_if(ready: impl Fn(u32) -> bool) -> bool {
    wanted() && answering(ASKED_UPSCALER.load(Relaxed), ready) != OWN
}

/// The render size on the path DLSS or FSR answers for an output of `width` x
/// `height`: the scale taken of it ([`larp_core::upscale::lit_scale`]). For
/// XeSS never under a third of the output, the least its presets take
/// ([`larp_core::upscale::xess_scaled_size`]).
pub fn render_size(width: i32, height: i32) -> (i32, i32) {
    let choice = taken();
    let asked = f64::from(f32::from_bits(choice as u32));
    let scale = larp_core::upscale::lit_scale(width, height, asked);
    let size = render_size_for_mode(upscaler_of(choice), width, height, scale);
    if scale < asked {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::info!(
                asked,
                scale,
                output = format_args!("{width}x{height}"),
                render = format_args!("{}x{}", size.0, size.1),
                "upscaler: the render size is held to 4096 pixels a side, the most the title's tiled lighting reaches \
                 (said once)"
            );
        }
    }
    size
}

/// NGX's Ultra Performance input is the nearest third of the output, not a
/// 16-pixel lighting tile. In particular, snapping 640x360 to 640x368 at
/// 1080p makes NGX reject the dispatch. Other upscalers keep the tile grid.
/// Pass the scale after the lighting limit ([`larp_core::upscale::lit_scale`]).
pub fn render_size_for_mode(mode: u32, width: i32, height: i32, scale: f64) -> (i32, i32) {
    if mode == XESS {
        return larp_core::upscale::xess_scaled_size(width, height, scale);
    }
    if mode == DLSS && scale as f32 == 1.0 / 3.0 {
        let third = |side: i32| {
            let side = side.max(1);
            (side / 3 + if side % 3 == 2 { 1 } else { 0 }).max(1)
        };
        return (third(width), third(height));
    }
    larp_core::upscale::scaled_size(width, height, scale)
}

/// The title's render scale as the settings set it, for its own temporal
/// upscaler (TAA2): the numerator in the high half, the denominator in the
/// low; 0 while the settings leave it at the title's, which is two thirds
/// of the output whatever the scale says.
static OWN_SCALE: AtomicU64 = AtomicU64::new(0);
/// [`OWN_SCALE`] as the title's last frame reset took it.
static OWN_TAKEN: AtomicU64 = AtomicU64::new(0);
/// The title's own upscaler takes its sizes from [`own_sizes`]
/// ([`own_sizes_placed`]).
static OWN_PLACED: AtomicBool = AtomicBool::new(false);

/// The detours that give the title's own upscaler the sizes of
/// [`own_sizes`] are placed (`apps/larp`): from here on a render scale asked
/// for it is taken by a frame reset.
pub fn own_sizes_placed() {
    OWN_PLACED.store(true, Relaxed);
}

/// Whether a frame reset is due for the render scale asked of the title's
/// own upscaler, `upscaler` answering ([`own_scale_waits`]).
pub fn own_scale_pending(upscaler: u32) -> bool {
    own_scale_waits(OWN_PLACED.load(Relaxed), upscaler, OWN_SCALE.load(Relaxed), OWN_TAKEN.load(Relaxed))
}

/// Whether the title's own upscaler, answering, still has its sizes from
/// another render scale than the settings ask: its frame reset is then
/// asked for ([`render_frame_begins`]). The title's settings manager asks
/// for one only when the value in its block changes, and the console
/// default leaves the block as it was (1/1 to the console default changes
/// nothing there). Never while the sizes are the title's own (not
/// `placed`): a reset would change nothing, and a scale kept in the
/// settings would ask for it at the first frame of every start, where the
/// title reads through a null pointer.
fn own_scale_waits(placed: bool, upscaler: u32, scale: u64, taken: u64) -> bool {
    placed && upscaler == OWN && scale != taken
}

/// Asks for a render size of `numerator / denominator` of the output size
/// on the title's own upscaler, or (`None`) for the title's own two thirds.
/// From any thread, taken at the title's next frame reset.
pub fn ask_own_scale(ratio: Option<(u32, u32)>) {
    let packed = match ratio {
        Some((n, d)) if n > 0 && d > 0 && n <= d => u64::from(n) << 32 | u64::from(d),
        _ => 0,
    };
    OWN_SCALE.store(packed, Relaxed);
}

/// The render size and the size it resolves to for an output of `width` x
/// `height` on the title's own upscaler, if the settings set its render
/// scale: each render side the output's times the scale as the title works
/// it out (`numerator * side / denominator`, rounding down), resolved to
/// the whole output as FidelityFX's is.
pub fn own_sizes(width: i32, height: i32) -> Option<((i32, i32), (i32, i32))> {
    own_sizes_at(OWN_SCALE.load(Relaxed), width, height)
}

fn own_sizes_at(packed: u64, width: i32, height: i32) -> Option<((i32, i32), (i32, i32))> {
    if packed == 0 || width <= 0 || height <= 0 {
        return None;
    }
    let (n, d) = (i64::from((packed >> 32) as u32), i64::from(packed as u32));
    let side = |output: i32| ((n * i64::from(output)) / d).clamp(1, i64::from(output)) as i32;
    Some(((side(width), side(height)), (width, height)))
}

#[cfg(test)]
mod view_tests {
    use super::Viewed;

    fn run(frames: impl IntoIterator<Item = u64>) -> Viewed {
        frames.into_iter().fold(None, |run, frame| Some(Viewed::after(run, frame))).expect("a frame")
    }

    #[test]
    fn a_view_is_settled_after_a_second_or_two_of_frames() {
        assert!(!run([100]).settled(100));
        assert!(!run(100..160).settled(160), "the first frames behind a loading screen");
        assert!(run(100..=160).settled(161));
        // Lists of a frame are recorded beside the next one's.
        assert!(run(100..=160).settled(160 + Viewed::BREAK));
        assert!(run((100..=160).step_by(2)).settled(161));
        assert!(run((100..=160).chain([159, 160])).settled(161), "a frame older than the last");
    }

    #[test]
    fn a_break_starts_over() {
        let played = run(100..=1000);
        assert!(!played.settled(1001 + Viewed::BREAK), "nothing upscaled for some frames");
        // A loading screen or a map, then the view again.
        let again = Viewed::after(Some(played), 1100);
        assert_eq!(again, Viewed { first: 1100, last: 1100 });
        assert!(!again.settled(1100));
        assert_eq!(Viewed::after(Some(played), 1000 + Viewed::BREAK).first, 100, "no break yet");
    }
}

#[cfg(test)]
mod own_scale_tests {
    use super::{DLSS, OWN, own_scale_waits, own_sizes_at};

    #[test]
    fn a_scale_change_the_block_does_not_show_still_resets_the_frame() {
        // 1/1 to the console default: the title's block holds 1/1 both ways.
        assert!(own_scale_waits(true, OWN, 0, packed(1, 1)));
        assert!(own_scale_waits(true, OWN, packed(1, 1), 0));
        assert!(!own_scale_waits(true, OWN, packed(1, 1), packed(1, 1)));
        // DLSS or FSR answering: the own upscaler's scale is not used.
        assert!(!own_scale_waits(true, DLSS, packed(1, 1), 0));
    }

    #[test]
    fn a_scale_the_title_does_not_read_asks_for_no_reset() {
        assert!(!own_scale_waits(false, OWN, packed(1, 1), 0));
        assert!(!own_scale_waits(false, OWN, 0, packed(1, 1)));
    }

    fn packed(n: u64, d: u64) -> u64 {
        n << 32 | d
    }

    #[test]
    fn the_titles_own_two_thirds_is_kept_while_nothing_is_set() {
        assert_eq!(own_sizes_at(0, 2560, 1440), None);
    }

    #[test]
    fn one_to_one_renders_the_whole_output() {
        assert_eq!(own_sizes_at(packed(1, 1), 2560, 1440), Some(((2560, 1440), (2560, 1440))));
    }

    #[test]
    fn a_part_is_of_the_output_not_of_two_thirds_of_it() {
        // 2/3 of 1440p, not 2/3 of the title's 1706x960.
        assert_eq!(own_sizes_at(packed(2, 3), 2560, 1440), Some(((1706, 960), (2560, 1440))));
        assert_eq!(own_sizes_at(packed(1, 2), 2560, 1440), Some(((1280, 720), (2560, 1440))));
        assert_eq!(own_sizes_at(packed(29, 30), 3840, 2160), Some(((3712, 2088), (3840, 2160))));
    }

    #[test]
    fn no_output_size_is_left_to_the_title() {
        assert_eq!(own_sizes_at(packed(1, 1), 0, 1440), None);
    }
}

// FidelityFX API constants (`ffx_api.h`, `ffx_upscale.h`).
const FFX_OK: u32 = 0;
const FFX_ERROR: u32 = 1;
const FFX_UNKNOWN_DESCTYPE: u32 = 2;
const FFX_PARAMETER: u32 = 6;
const CREATE_UPSCALE: u64 = 0x0001_0000;
const DISPATCH_UPSCALE: u64 = 0x0001_0001;
const QUERY_PHASE_COUNT: u64 = 0x0001_0004;
const QUERY_JITTER_OFFSET: u64 = 0x0001_0005;
const QUERY_GPU_MEMORY: u64 = 0x0001_0008;
/// `FFX_UPSCALE_ENABLE_*` create flags.
const FFX_HDR: u32 = 1 << 0;
const FFX_DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
const FFX_MV_JITTERED: u32 = 1 << 2;
const FFX_DEPTH_INVERTED: u32 = 1 << 3;
const FFX_AUTO_EXPOSURE: u32 = 1 << 5;

// NGX constants (`nvsdk_ngx_defs.h`).
const NGX_VERSION_API: u32 = 0x15;
const NGX_ENGINE_CUSTOM: i32 = 0;
const NGX_FEATURE_SUPER_SAMPLING: i32 = 1;
const DLSS_IS_HDR: i32 = 1 << 0;
const DLSS_MV_LOW_RES: i32 = 1 << 1;
const DLSS_MV_JITTERED: i32 = 1 << 2;
const DLSS_DEPTH_INVERTED: i32 = 1 << 3;
const DLSS_AUTO_EXPOSURE: i32 = 1 << 6;
/// `NVSDK_NGX_DLSS_Hint_Render_Preset_K`: the first transformer model, asked
/// by default at every mode on RTX 20/30, whose tensor cores have no FP8
/// math, and elsewhere at DLAA, Ultra Quality, Quality and Balanced
/// ([`default_preset`]).
const PRESET_K: u32 = 11;
/// The last preset that reads the title's reactive mask ([`MaskFor`]).
const PRESET_F: u32 = 6;
/// `NVSDK_NGX_DLSS_Hint_Render_Preset_L`: the transformer model for Ultra
/// Performance, asked by default there on every adapter but RTX 20/30.
const PRESET_L: u32 = 12;
/// `NVSDK_NGX_DLSS_Hint_Render_Preset_M`: the transformer model for
/// Performance, asked by default there on every adapter but RTX 20/30.
const PRESET_M: u32 = 13;
/// `NVSDK_NGX_PerfQuality_Value`: the mode a feature is made for.
const PQ_MAX_PERF: i32 = 0;
const PQ_BALANCED: i32 = 1;
const PQ_MAX_QUALITY: i32 = 2;
const PQ_ULTRA_PERFORMANCE: i32 = 3;
const PQ_ULTRA_QUALITY: i32 = 4;
const PQ_DLAA: i32 = 5;
/// `NVSDK_NGX_Feature_RayReconstruction`: DLSS's denoising upscaler
/// (`crate::rr`).
const NGX_FEATURE_RAY_RECONSTRUCTION: i32 = 13;
/// `NVSDK_NGX_DLSS_Denoise_Mode_DLUnified`: the one denoise mode there is.
const RR_DENOISE_MODE_DL_UNIFIED: i32 = 1;
/// `NVSDK_NGX_DLSS_Roughness_Mode_Packed`: the roughness is in the normals'
/// `.w` (`crate::rr` `Guides::normals_roughness`).
const RR_ROUGHNESS_MODE_PACKED: u32 = 1;
/// `NVSDK_NGX_DLSS_Depth_Type_HW`: the depth is the depth buffer's, not
/// linear.
const RR_DEPTH_TYPE_HW: u32 = 1;
/// `NVSDK_NGX_RayReconstruction_Hint_Render_Preset_Default`: "default
/// behavior, may or may not change after OTA", the model the feature library
/// picks itself. Asked unless `LARP_DLSS_RR_PRESET` names one
/// ([`rr_preset_asked`]). Super resolution's presets (K, L, M) are no models
/// of ray reconstruction's.
///
/// This and the three below are from `include/nvsdk_ngx_defs_dlssd.h` of
/// NVIDIA/DLSS (commit 9981c63), lines 38 and 42 to 44, with its words.
const RR_PRESET_DEFAULT: u32 = 0;
/// `NVSDK_NGX_RayReconstruction_Hint_Render_Preset_D`: "Transformer model".
const RR_PRESET_D: u32 = 4;
/// `..._Preset_E`: "Latest transformer model (must use if DoF guide is
/// needed)".
const RR_PRESET_E: u32 = 5;
/// `..._Preset_F`: "Default model RR2".
const RR_PRESET_F: u32 = 6;

/// `LARP_DLSS_RR_PRESET` (`d`, `e`, `f` or `default`, read once at NGX's
/// start): the model asked for ray reconstruction at every mode, for
/// comparing pictures. None: it names none, and NGX picks
/// ([`RR_PRESET_DEFAULT`]).
fn rr_preset_asked() -> Option<u32> {
    rr_preset_of(larp_core::switch::word("LARP_DLSS_RR_PRESET", &["d", "e", "f", "default"]))
}

fn rr_preset_of(word: Option<&str>) -> Option<u32> {
    match word? {
        "d" => Some(RR_PRESET_D),
        "e" => Some(RR_PRESET_E),
        "f" => Some(RR_PRESET_F),
        "default" => Some(RR_PRESET_DEFAULT),
        _ => None,
    }
}

/// Ray reconstruction's model, for the start's line.
fn rr_preset_says(asked: Option<u32>) -> String {
    match asked {
        None => "NGX's default preset".to_owned(),
        Some(RR_PRESET_DEFAULT) => "NGX's default preset (LARP_DLSS_RR_PRESET)".to_owned(),
        Some(preset) => format!("preset {} (LARP_DLSS_RR_PRESET)", preset_name(preset)),
    }
}

/// `NVSDK_NGX_SUCCEED`.
pub(crate) fn succeeded(result: u32) -> bool {
    result & 0xFFF0_0000 != 0xBAD0_0000
}

/// What NGX's header says of a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResultName {
    /// The header's name for it, without the `NVSDK_NGX_Result_` or
    /// `NVSDK_NGX_Result_FAIL_` before it.
    pub name: &'static str,
    /// The header's comment on it, in short.
    pub meaning: &'static str,
}

/// The name and meaning NGX's header gives a failure (`NVSDK_NGX_Result`).
/// None: a success, or a failure the header has no name for.
///
/// From `include/nvsdk_ngx_defs.h` of NVIDIA/DLSS (commit 9981c63), lines
/// 96 to 178; each arm names the line of its value.
pub(crate) fn result_name(result: u32) -> Option<ResultName> {
    let (name, meaning) = match result {
        // Line 102.
        0xBAD0_0000 => ("Fail", "a failure of no named kind"),
        // Line 106.
        0xBAD0_0001 => (
            "FeatureNotSupported",
            "not supported by this system, card or graphics API",
        ),
        // Line 113.
        0xBAD0_0002 => (
            "PlatformError",
            "an error in the graphics API, the operating system or a library NGX uses, such as NvAPI",
        ),
        // Line 118.
        0xBAD0_0003 => (
            "FeatureAlreadyExists",
            "a feature with the same parameters exists already",
        ),
        // Line 121.
        0xBAD0_0004 => ("FeatureNotFound", "no feature of this handle was found"),
        // Line 125.
        0xBAD0_0005 => (
            "InvalidParameter",
            "a parameter had the wrong value or type, or a required one was missing",
        ),
        // Line 130.
        0xBAD0_0006 => (
            "ScratchBufferTooSmall",
            "a scratch buffer was needed, and none or too small a one was given",
        ),
        // Line 134.
        0xBAD0_0007 => ("NotInitialized", "NGX was not initialised"),
        // Line 138.
        0xBAD0_0008 => (
            "UnsupportedInputFormat",
            "an input buffer has a format that is not supported",
        ),
        // Line 143.
        0xBAD0_0009 => (
            "RWFlagMissing",
            "an output buffer does not allow unordered access",
        ),
        // Line 146.
        0xBAD0_000A => ("MissingInput", "a required input was not given"),
        // Line 150.
        0xBAD0_000B => (
            "UnableToInitializeFeature",
            "the feature could not be initialised, likely because its library was not found",
        ),
        // Line 154.
        0xBAD0_000C => ("OutOfDate", "a newer driver or feature library is needed"),
        // Line 158.
        0xBAD0_000D => ("OutOfGPUMemory", "not enough GPU memory"),
        // Line 161.
        0xBAD0_000E => (
            "UnsupportedFormat",
            "a buffer has a format that is not supported",
        ),
        // Line 165.
        0xBAD0_000F => (
            "UnableToWriteToAppDataPath",
            "NGX has no permission to write to its data folder",
        ),
        // Line 169.
        0xBAD0_0010 => (
            "UnsupportedParameter",
            "a parameter or its value is not supported by this version",
        ),
        // Line 173.
        0xBAD0_0011 => (
            "Denied",
            "NVIDIA has restricted the feature for this application",
        ),
        // Line 177.
        0xBAD0_0012 => (
            "NotImplemented",
            "not implemented in this version of NGX, the driver or the feature library",
        ),
        _ => return None,
    };
    Some(ResultName { name, meaning })
}

/// A result code as a message shows it: the number, and where the header
/// names it ([`result_name`]) the name and meaning, as in
/// `0xbad00005 (InvalidParameter: a parameter had the wrong value ...)`.
pub(crate) fn result_text(result: u32) -> String {
    match result_name(result) {
        Some(ResultName { name, meaning }) => format!("{result:#x} ({name}: {meaning})"),
        None => format!("{result:#x}"),
    }
}

/// A feature's `FeatureInitResult` capability parameter as a message shows
/// it: a result code ([`result_text`]) NGX gives as a signed integer, or
/// that NGX gave none.
pub(crate) fn init_result_text(init_result: Option<i32>) -> String {
    init_result.map_or("not given".to_owned(), |result| result_text(result as u32))
}

#[cfg(test)]
mod result_tests {
    use super::{init_result_text, result_name, result_text, succeeded};

    /// Every failure of the header's `NVSDK_NGX_Result`, in its order.
    const NAMES: [(u32, &str); 19] = [
        (0xBAD0_0000, "Fail"),
        (0xBAD0_0001, "FeatureNotSupported"),
        (0xBAD0_0002, "PlatformError"),
        (0xBAD0_0003, "FeatureAlreadyExists"),
        (0xBAD0_0004, "FeatureNotFound"),
        (0xBAD0_0005, "InvalidParameter"),
        (0xBAD0_0006, "ScratchBufferTooSmall"),
        (0xBAD0_0007, "NotInitialized"),
        (0xBAD0_0008, "UnsupportedInputFormat"),
        (0xBAD0_0009, "RWFlagMissing"),
        (0xBAD0_000A, "MissingInput"),
        (0xBAD0_000B, "UnableToInitializeFeature"),
        (0xBAD0_000C, "OutOfDate"),
        (0xBAD0_000D, "OutOfGPUMemory"),
        (0xBAD0_000E, "UnsupportedFormat"),
        (0xBAD0_000F, "UnableToWriteToAppDataPath"),
        (0xBAD0_0010, "UnsupportedParameter"),
        (0xBAD0_0011, "Denied"),
        (0xBAD0_0012, "NotImplemented"),
    ];

    #[test]
    fn every_failure_of_the_header_has_its_name() {
        for (at, (result, name)) in NAMES.into_iter().enumerate() {
            assert_eq!(result, 0xBAD0_0000 + at as u32, "{name}");
            assert!(!succeeded(result), "{name}");
            assert_eq!(
                result_name(result).map(|named| named.name),
                Some(name),
                "{result:#x}"
            );
        }
    }

    #[test]
    fn every_name_has_a_meaning_of_its_own() {
        let meanings: std::collections::BTreeSet<&str> = NAMES
            .iter()
            .filter_map(|&(result, _)| result_name(result))
            .map(|named| named.meaning)
            .collect();
        assert_eq!(meanings.len(), NAMES.len(), "{meanings:?}");
        assert!(meanings.iter().all(|meaning| !meaning.is_empty()));
    }

    #[test]
    fn a_result_the_header_names_is_shown_with_its_name_and_meaning() {
        assert_eq!(
            result_text(0xBAD0_0005),
            "0xbad00005 (InvalidParameter: a parameter had the wrong value or type, or a required one was missing)"
        );
        assert_eq!(
            result_text(0xBAD0_0000),
            "0xbad00000 (Fail: a failure of no named kind)"
        );
        assert!(result_text(0xBAD0_0012).starts_with("0xbad00012 (NotImplemented: "));
    }

    #[test]
    fn a_result_the_header_does_not_name_is_shown_as_its_number() {
        // One past the header's last, a success and a number of another library's.
        for (result, shown) in [
            (0xBAD0_0013, "0xbad00013"),
            (1, "0x1"),
            (0x8007_000E, "0x8007000e"),
        ] {
            assert_eq!(result_name(result), None, "{shown}");
            assert_eq!(result_text(result), shown);
        }
    }

    #[test]
    fn a_feature_init_result_is_shown_as_the_result_code_it_is() {
        // 0xBAD0000B as NGX gives it, in a signed integer.
        let shown = init_result_text(Some(0xBAD0_000B_u32 as i32));
        assert!(
            shown.starts_with("0xbad0000b (UnableToInitializeFeature: "),
            "{shown}"
        );
        assert_eq!(init_result_text(Some(1)), "0x1");
        assert_eq!(init_result_text(None), "not given");
    }
}

// The core's exports (`nvsdk_ngx.h`; `__cdecl`, the Win64 convention).
type InitProjectId = unsafe extern "C" fn(
    project: *const u8,
    engine: i32,
    engine_version: *const u8,
    data_path: *const u16,
    device: *mut c_void,
    version: u32,
    info: *const CommonInfo,
) -> u32;
pub(crate) type GetParams = unsafe extern "C" fn(out: *mut *mut Params) -> u32;
pub(crate) type DestroyParams = unsafe extern "C" fn(params: *mut Params) -> u32;
pub(crate) type CreateFeature =
    unsafe extern "C" fn(list: *mut c_void, feature: i32, params: *mut Params, handle: *mut *mut c_void) -> u32;
pub(crate) type EvaluateFeature =
    unsafe extern "C" fn(list: *mut c_void, handle: *const c_void, params: *const Params, progress: *const c_void) -> u32;
pub(crate) type ReleaseFeature = unsafe extern "C" fn(handle: *mut c_void) -> u32;
type LogCallback = unsafe extern "C" fn(message: *const u8, level: u32, feature: i32);

/// `NVSDK_NGX_FeatureCommonInfo`.
#[repr(C)]
struct CommonInfo {
    paths: *const *const u16,
    path_count: u32,
    internal: *mut c_void,
    log: Option<LogCallback>,
    log_level: u32,
    other_sinks_off: bool,
}

/// `NVSDK_NGX_Parameter`: a C++ object, its virtual function table first.
#[repr(C)]
pub(crate) struct Params {
    vtable: *const usize,
}

/// Where each `Set` and `Get` overload of `NVSDK_NGX_Parameter` is in its
/// table. Declared: `Set` for u64, f32, f64, u32, i32, D3D11, D3D12,
/// pointer, the same eight `Get`, then `Reset`. MSVC places the overloads
/// of one name in reverse order of declaration; which layout the core has
/// is found at start ([`probe`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    set_u32: usize,
    set_i32: usize,
    set_f32: usize,
    set_d3d12: usize,
    set_pointer: usize,
    get_u32: usize,
    get_i32: usize,
    get_f32: usize,
    name: &'static str,
}

pub(crate) const LAYOUTS: [Layout; 2] = [
    Layout {
        set_u32: 4,
        set_i32: 3,
        set_f32: 6,
        set_d3d12: 1,
        set_pointer: 0,
        get_u32: 12,
        get_i32: 11,
        get_f32: 14,
        name: "overloads in reverse order",
    },
    Layout {
        set_u32: 3,
        set_i32: 4,
        set_f32: 1,
        set_d3d12: 6,
        set_pointer: 7,
        get_u32: 11,
        get_i32: 12,
        get_f32: 9,
        name: "overloads in declared order",
    },
];

/// A parameter map of NGX's and the layout of its table.
#[derive(Clone, Copy)]
pub(crate) struct Map {
    pub(crate) params: *mut Params,
    pub(crate) layout: Layout,
}

impl Map {
    fn slot(&self, index: usize) -> usize {
        // SAFETY: a live map from the core; its table has 17 entries and
        // every index here is below that.
        unsafe { (*self.params).vtable.add(index).read() }
    }

    pub(crate) fn set_u32(&self, name: &std::ffi::CStr, value: u32) {
        // SAFETY: the table's entry for this overload ([`Layout`]).
        let f: unsafe extern "C" fn(*mut Params, *const u8, u32) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_u32)) };
        // SAFETY: a live map and a terminated name.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    pub(crate) fn set_i32(&self, name: &std::ffi::CStr, value: i32) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, i32) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_i32)) };
        // SAFETY: as `set_u32`.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    pub(crate) fn set_f32(&self, name: &std::ffi::CStr, value: f32) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, f32) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_f32)) };
        // SAFETY: as `set_u32`.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    pub(crate) fn set_resource(&self, name: &std::ffi::CStr, value: *mut c_void) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, *mut c_void) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_d3d12)) };
        // SAFETY: as `set_u32`; NGX holds no reference to the resource.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    /// A pointer the feature reads at its evaluation (a matrix): it must stay
    /// valid until then.
    pub(crate) fn set_pointer(&self, name: &std::ffi::CStr, value: *const c_void) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, *const c_void) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_pointer)) };
        // SAFETY: as `set_u32`.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    /// A `Get` overload into eight bytes (wider than any of the kinds read).
    fn get(&self, index: usize, name: &std::ffi::CStr) -> Option<u64> {
        let mut out = 0u64;
        // SAFETY: the table's entry; every overload takes a pointer to at
        // most eight bytes.
        let f: unsafe extern "C" fn(*const Params, *const u8, *mut u64) -> u32 =
            unsafe { std::mem::transmute(self.slot(index)) };
        // SAFETY: a live map, a terminated name and eight writable bytes.
        let result = unsafe { f(self.params, name.as_ptr().cast(), &mut out) };
        succeeded(result).then_some(out)
    }

    pub(crate) fn get_i32(&self, name: &std::ffi::CStr) -> Option<i32> {
        self.get(self.layout.get_i32, name).map(|v| v as u32 as i32)
    }

    pub(crate) fn get_u32(&self, name: &std::ffi::CStr) -> Option<u32> {
        self.get(self.layout.get_u32, name).map(|v| v as u32)
    }
}

/// The core's functions and what init gave.
pub(crate) struct Ngx {
    pub(crate) capability: GetParams,
    pub(crate) allocate: GetParams,
    pub(crate) destroy: DestroyParams,
    pub(crate) create: CreateFeature,
    pub(crate) evaluate: EvaluateFeature,
    pub(crate) release: ReleaseFeature,
    pub(crate) layout: Layout,
    /// The adapter's architecture, which picks the default presets.
    arch: crate::mfg::Arch,
    /// The preset `LARP_DLSS_PRESET` names for every mode, if it names one.
    preset_override: Option<u32>,
    /// The preset `LARP_DLSS_RR_PRESET` names for ray reconstruction, if it
    /// names one ([`rr_preset_asked`]).
    rr_preset: Option<u32>,
    negate_jitter: bool,
    #[cfg(test)]
    evaluation_us: Option<u64>,
}

impl Ngx {
    /// The preset NGX is asked for a feature of `kind` at the mode `quality`.
    fn preset_for(&self, kind: FeatureKind, quality: i32) -> u32 {
        hint_preset(kind, self.arch, self.preset_override, self.rr_preset, quality)
    }
}

// SAFETY: function pointers into the core, and plain values.
unsafe impl Send for Ngx {}
// SAFETY: as above; calls into NGX go under [`LOCK`].
unsafe impl Sync for Ngx {}

static NGX: OnceLock<Ngx> = OnceLock::new();

/// NGX, once [`prepare`] made it ready and as long as it is not lost
/// ([`NGX_LOST`]): whoever calls into it asks here first, and again for the
/// call itself ([`lock`]), which is what holds.
pub(crate) fn ngx() -> Option<&'static Ngx> {
    NGX.get().filter(|_| !ngx_lost())
}

/// `NVSDK_NGX_Result_FAIL_PlatformError`.
const PLATFORM_ERROR: u32 = 0xBAD0_0002;

/// Ray reconstruction's evaluation ended in [`PLATFORM_ERROR`]: what NGX
/// works with below itself, the driver, no longer answers it, and its next
/// call (the making of super resolution's feature first of all) can end the
/// process inside the driver. From then to the end of the run nothing calls
/// NGX, not even to release a feature, and DLSS is refused as where NGX
/// refuses its feature ([`dlss_refused`]).
///
/// Set with NGX's lock held, by the evaluation that failed ([`evaluate`]),
/// and asked by everybody who takes that lock for a call ([`lock`]): one who
/// had NGX in hand already and waited for that evaluation makes no call
/// behind it.
static NGX_LOST: AtomicBool = AtomicBool::new(false);

/// Whether NGX is left alone for the rest of the run ([`NGX_LOST`]).
pub(crate) fn ngx_lost() -> bool {
    NGX_LOST.load(std::sync::atomic::Ordering::SeqCst)
}

/// Whether an evaluation of a feature of `kind` that ended with `result`
/// leaves NGX not to be called again ([`NGX_LOST`]).
fn loses_ngx(kind: FeatureKind, result: u32) -> bool {
    kind == FeatureKind::RayReconstruction && result == PLATFORM_ERROR
}

/// NGX's lock in hand, for a call into it.
pub(crate) struct Held(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

impl Held {
    /// NGX is not called again in this run ([`NGX_LOST`]): by the one who
    /// holds the lock, so that nobody is between the question and a call.
    fn lose_ngx(&self) {
        NGX_LOST.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// NGX is lost, by an evaluation that ended with `result`: said once, and
/// [`ready`] says DLSS cannot answer. Outside NGX's lock ([`Held::lose_ngx`]
/// is what keeps everybody out).
fn ngx_was_lost(result: u32) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if SAID.swap(true, Relaxed) {
        return;
    }
    // (The reason first: `status` reads it once the other is set.)
    missing(DLSS, &result_text(result));
    DLSS_REFUSED.store(true, Relaxed);
    tracing::error!(
        result = %result_text(result),
        instead = name(asked_upscaler()),
        live = live(),
        "DLSS: the graphics driver failed under Ray Reconstruction's evaluation; NGX is not called again in this \
         run, and another upscaler answers from the title's next frame reset (not live: the picture is not \
         upscaled until the next start)"
    );
}

/// NGX's calls are not thread-safe: every one goes under this, and
/// [`NGX_LOST`] is set under it.
static LOCK: Mutex<()> = Mutex::new(());

/// NGX's lock, for one call into it or several. None: NGX is lost
/// ([`NGX_LOST`]), asked with the lock in hand: no call is made.
pub(crate) fn lock() -> Option<Held> {
    let held = Held(LOCK.lock().unwrap_or_else(|e| e.into_inner()));
    (!ngx_lost()).then_some(held)
}

/// A UTF-16 string, terminated.
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// The folders the registry names for NGX's core, in the order NVIDIA's
/// own loader reads them (`nvsdk_ngx_loader.h`): the driver's keys (a
/// driver installed into the driver store), then the older location, which
/// is the one Wine and Proton set. The loader's first source, a query of
/// the adapter for the same path, is not made.
fn core_folders() -> Vec<String> {
    [
        (r"SYSTEM\CurrentControlSet\Services\nvlddmkm\Parameters\NGXCore", "NGXPath"),
        (r"SYSTEM\CurrentControlSet\Services\nvlddmkm\NGXCore", "NGXPath"),
        (r"SOFTWARE\NVIDIA Corporation\Global\NGXCore", "FullPath"),
    ]
    .into_iter()
    .filter_map(|(key, value)| registry_text(key, value))
    .collect()
}

/// A text value under `HKEY_LOCAL_MACHINE`.
fn registry_text(key: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key = wide(key);
    let value = wide(value);
    let mut buffer = vec![0u16; 1024];
    let mut bytes = (buffer.len() * 2) as u32;
    // SAFETY: terminated strings and a buffer of `bytes` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return None;
    }
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..len]))
}

/// Loads NGX's core: from the registry's folders, else by name.
fn load_core() -> Result<(usize, String), String> {
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
    let mut tried = Vec::new();
    let named = core_folders().into_iter().map(|folder| format!(r"{}\_nvngx.dll", folder.trim_end_matches('\\')));
    for path in named.chain(["_nvngx.dll".to_owned(), "nvngx.dll".to_owned()]) {
        let w = wide(&path);
        // SAFETY: a terminated path.
        let module = unsafe { LoadLibraryW(w.as_ptr()) };
        if !module.is_null() {
            return Ok((module as usize, path));
        }
        tried.push(path);
    }
    Err(format!("no NGX core ({})", tried.join(", ")))
}

fn export(module: usize, name: &std::ffi::CStr) -> Result<usize, String> {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    // SAFETY: a loaded module and a terminated name.
    match unsafe { GetProcAddress(module as _, name.as_ptr().cast()) } {
        Some(f) => Ok(f as usize),
        None => Err(format!("the NGX core has no {}", name.to_string_lossy())),
    }
}

/// The model folder (`LARP_DLSS_PATH`), or `dlss\` beside `larp.exe` if present:
/// NGX looks for its models there after the program's own folder.
pub(crate) fn model_folder() -> Option<String> {
    folder_of(std::env::var("LARP_DLSS_PATH").ok()).or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("dlss")))
            .filter(|d| d.is_dir())
            .map(|d| d.display().to_string())
    })
}

/// The folder a variable of the value `value` names, without the spaces
/// and quotes cmd keeps (`set LARP_DLSS_PATH="D:\My Games\dlss"`): none where
/// it is not set or nothing is left.
fn folder_of(value: Option<String>) -> Option<String> {
    value
        .and_then(|v| larp_core::config::env_path_value(std::ffi::OsStr::new(&v)))
        .map(|p| p.display().to_string())
}

#[cfg(test)]
#[test]
fn a_variable_that_is_unset_empty_or_blank_names_no_folder() {
    for value in [None, Some(""), Some("  "), Some("\t")] {
        assert_eq!(folder_of(value.map(str::to_owned)), None, "{value:?}");
    }
    let named = Some(r"C:\Larp\bin\dlss".to_owned());
    assert_eq!(folder_of(named.clone()), named);
    for value in [r#""C:\Larp\bin\dlss""#, r"C:\Larp\bin\dlss ", r#" "C:\Larp\bin\dlss" "#] {
        assert_eq!(folder_of(Some(value.to_owned())), named, "{value:?}");
    }
    assert_eq!(folder_of(Some(r#""""#.to_owned())), None);
}

/// NGX's own log lines (`LARP_DLSS_LOG=1`).
unsafe extern "C" fn ngx_log(message: *const u8, _level: u32, _feature: i32) {
    if message.is_null() {
        return;
    }
    // SAFETY: NGX passes a terminated string, valid for the call.
    let text = unsafe { std::ffi::CStr::from_ptr(message.cast()) };
    // This callback is registered only when LARP_DLSS_LOG=1. Keep it at INFO
    // so an opt-in NGX capture is available in ordinary release builds too;
    // the release logging cap intentionally filters DEBUG events.
    tracing::info!(
        "NGX: the library says: {}",
        text.to_string_lossy().trim_end()
    );
}

/// Which layout the core's parameter maps have: an integer and a float set
/// and read back on a map of its own. None if neither layout reads them.
fn probe(allocate: GetParams, destroy: DestroyParams) -> Option<Layout> {
    for layout in LAYOUTS {
        let mut params = std::ptr::null_mut();
        // SAFETY: the core's export; it writes the map's pointer.
        if !succeeded(unsafe { allocate(&mut params) }) || params.is_null() {
            return None;
        }
        let map = Map { params, layout };
        map.set_u32(c"larp.probe.u32", 0x1234_5678);
        map.set_f32(c"larp.probe.f32", 2.5);
        let whole = map.get_u32(c"larp.probe.u32") == Some(0x1234_5678)
            && map.get(layout.get_f32, c"larp.probe.f32").map(|v| v as u32) == Some(2.5f32.to_bits());
        // SAFETY: a map from `allocate`.
        unsafe { destroy(params) };
        if whole {
            return Some(layout);
        }
    }
    None
}

/// The preset NGX is asked for a feature of the mode `quality` (a
/// `PerfQualityValue`) when `LARP_DLSS_PRESET` names none: K at every mode
/// before Ada, whose tensor cores have no FP8 math; from Ada on and on any
/// other adapter, NVIDIA's table by mode: M at Performance, L at Ultra
/// Performance, K at DLAA, Ultra Quality, Quality and Balanced.
fn default_preset(arch: crate::mfg::Arch, quality: i32) -> u32 {
    use crate::mfg::Arch;
    match arch {
        Arch::AmpereTuring => PRESET_K,
        Arch::Ada | Arch::Blackwell | Arch::Other => match quality {
            PQ_MAX_PERF => PRESET_M,
            PQ_ULTRA_PERFORMANCE => PRESET_L,
            _ => PRESET_K,
        },
    }
}

/// The preset for a feature of the mode `quality`: the one
/// `LARP_DLSS_PRESET` names, at every mode, else [`default_preset`].
fn preset_for_mode(arch: crate::mfg::Arch, override_preset: Option<u32>, quality: i32) -> u32 {
    override_preset.unwrap_or_else(|| default_preset(arch, quality))
}

/// The preset for a feature of `kind` at the mode `quality`: super
/// resolution's by [`preset_for_mode`]; ray reconstruction's is
/// [`RR_PRESET_DEFAULT`] unless `LARP_DLSS_RR_PRESET` names one (`rr_preset`),
/// as `LARP_DLSS_PRESET` and super resolution's defaults name models of super
/// resolution's only.
fn hint_preset(
    kind: FeatureKind,
    arch: crate::mfg::Arch,
    override_preset: Option<u32>,
    rr_preset: Option<u32>,
    quality: i32,
) -> u32 {
    match kind {
        FeatureKind::SuperResolution => preset_for_mode(arch, override_preset, quality),
        FeatureKind::RayReconstruction => rr_preset.unwrap_or(RR_PRESET_DEFAULT),
    }
}

/// The preset `LARP_DLSS_PRESET` names (a letter or the number), if it names
/// one NGX has. Read once, at NGX's start: a value it does not know is said
/// once, and the defaults by architecture and mode are asked.
fn preset_override() -> Option<u32> {
    let value = std::env::var("LARP_DLSS_PRESET").ok();
    match parse_preset(value.as_deref()) {
        Ok(preset) => preset,
        Err(v) => {
            tracing::warn!(
                "LARP_DLSS_PRESET=\"{v}\" is no preset NGX has (A to O, or 0 to 15): \
                 the default presets by architecture and mode are asked"
            );
            None
        }
    }
}

/// `LARP_DLSS_PRESET`'s value as NGX's preset number: `A`..`O` are 1..15,
/// and a number is taken as it is if NGX has it (0, its default, to 15).
/// Unset or blank names none; anything else is the trimmed value, refused.
fn parse_preset(value: Option<&str>) -> Result<Option<u32>, &str> {
    let v = value.unwrap_or("").trim();
    if v.is_empty() {
        return Ok(None);
    }
    match v.parse::<u32>() {
        Ok(n @ 0..=15) => Ok(Some(n)),
        Ok(_) => Err(v),
        Err(_) => match v.to_ascii_uppercase().as_bytes() {
            [c @ b'A'..=b'O'] => Ok(Some(u32::from(c - b'A') + 1)),
            _ => Err(v),
        },
    }
}

fn preset_name(preset: u32) -> String {
    match preset {
        1..=15 => char::from(b'A' + (preset - 1) as u8).to_string(),
        n => n.to_string(),
    }
}

/// Makes NGX ready on the host device, before the title runs: loads the
/// core, initialises it with a project identifier, asks whether DLSS is
/// there and checks the parameter maps' layout. Ok: the line to print;
/// Err: why DLSS is not used.
pub fn prepare() -> Result<String, String> {
    let _zone = larp_tracy::zone!("upscaler: prepare");
    let host = crate::host::host().ok_or("no host D3D12 device")?;
    let (module, core) = load_core()?;
    let init = export(module, c"NVSDK_NGX_D3D12_Init_ProjectID")?;
    let get_capability = export(module, c"NVSDK_NGX_D3D12_GetCapabilityParameters")?;
    let allocate = export(module, c"NVSDK_NGX_D3D12_AllocateParameters")?;
    let destroy = export(module, c"NVSDK_NGX_D3D12_DestroyParameters")?;
    let create = export(module, c"NVSDK_NGX_D3D12_CreateFeature")?;
    let evaluate = export(module, c"NVSDK_NGX_D3D12_EvaluateFeature")?;
    let release = export(module, c"NVSDK_NGX_D3D12_ReleaseFeature")?;
    // SAFETY: the core's exports, of these signatures (`nvsdk_ngx.h`).
    let (init, get_capability, allocate, destroy, create, evaluate, release): (
        InitProjectId,
        GetParams,
        GetParams,
        DestroyParams,
        CreateFeature,
        EvaluateFeature,
        ReleaseFeature,
    ) = unsafe {
        (
            std::mem::transmute::<usize, InitProjectId>(init),
            std::mem::transmute::<usize, GetParams>(get_capability),
            std::mem::transmute::<usize, GetParams>(allocate),
            std::mem::transmute::<usize, DestroyParams>(destroy),
            std::mem::transmute::<usize, CreateFeature>(create),
            std::mem::transmute::<usize, EvaluateFeature>(evaluate),
            std::mem::transmute::<usize, ReleaseFeature>(release),
        )
    };
    // The model's folder, searched after the program's own (or `dlss\` beside `larp.exe`).
    let model = model_folder();
    // Kept for the run: NGX may look in the folder after init returns.
    let paths: &'static [*const u16] = Box::leak(
        model.as_deref().map(|p| Box::leak(wide(p).into_boxed_slice()).as_ptr()).into_iter().collect(),
    );
    let log = larp_core::switch::on("LARP_DLSS_LOG");
    let info: &'static CommonInfo = Box::leak(Box::new(CommonInfo {
        paths: if paths.is_empty() { std::ptr::null() } else { paths.as_ptr() },
        path_count: paths.len() as u32,
        internal: std::ptr::null_mut(),
        log: log.then_some(ngx_log as LogCallback),
        log_level: u32::from(log),
        other_sinks_off: false,
    }));
    // NGX writes its own files (logs) under this folder.
    let data = wide(&std::env::temp_dir().to_string_lossy());
    // A project identifier of ours (GUID form), engine "custom".
    const PROJECT: &std::ffi::CStr = c"6e0c1f52-5b0a-4c1e-9d63-2f1a7c9b4d10";
    // SAFETY: the export, with terminated strings, the live host device and
    // an information block that outlives the call.
    let result = unsafe {
        init(
            PROJECT.as_ptr().cast(),
            NGX_ENGINE_CUSTOM,
            c"1.0".as_ptr().cast(),
            data.as_ptr(),
            host.device.as_raw(),
            NGX_VERSION_API,
            info,
        )
    };
    if !succeeded(result) {
        return Err(format!(
            "NGX init refused ({}; core {core})",
            result_text(result)
        ));
    }
    let layout = probe(allocate, destroy).ok_or("NGX's parameter maps have neither known layout")?;
    let mut caps = std::ptr::null_mut();
    // SAFETY: the export; it writes the map's pointer.
    let result = unsafe { get_capability(&mut caps) };
    if !succeeded(result) || caps.is_null() {
        return Err(format!(
            "NGX gave no capability parameters ({})",
            result_text(result)
        ));
    }
    let map = Map { params: caps, layout };
    let available = map.get_i32(c"SuperSampling.Available");
    let old_driver = map.get_i32(c"SuperSampling.NeedsUpdatedDriver");
    let init_result = map.get_i32(c"SuperSampling.FeatureInitResult");
    let rr_said = map.get_i32(c"SuperSamplingDenoising.Available");
    let rr_available = rr_said == Some(1);
    // Why not, read only where it is not.
    let rr_missing = (!rr_available).then(|| {
        (
            rr_said,
            map.get_i32(c"SuperSamplingDenoising.NeedsUpdatedDriver"),
            map.get_i32(c"SuperSamplingDenoising.FeatureInitResult"),
        )
    });
    // SAFETY: a map from `get_capability`, which the caller destroys.
    unsafe { destroy(caps) };
    if old_driver.is_some_and(|v| v != 0) {
        return Err("DLSS needs a newer driver".to_owned());
    }
    if available != Some(1) {
        return Err(format!(
            "DLSS is not available (SuperSampling.Available {available:?}, FeatureInitResult {}; \
             model folder {})",
            init_result_text(init_result),
            model.as_deref().unwrap_or("none: LARP_DLSS_PATH unset")
        ));
    }
    let arch = crate::mfg::arch();
    let preset_override = preset_override();
    let presets = match (preset_override, arch) {
        (Some(preset), _) => format!("preset {} (LARP_DLSS_PRESET)", preset_name(preset)),
        (None, crate::mfg::Arch::AmpereTuring) => "preset K (default for RTX 20/30)".to_owned(),
        (None, _) => "presets K/M/L by mode (default for Ada/Blackwell and other adapters)".to_owned(),
    };
    let negate_jitter = parse_negate_jitter(std::env::var("LARP_DLSS_JITTER").ok().as_deref());
    let rr_preset = rr_preset_asked();
    let _ = NGX.set(Ngx {
        capability: get_capability,
        allocate,
        destroy,
        create,
        evaluate,
        release,
        layout,
        arch,
        preset_override,
        rr_preset,
        negate_jitter,
        #[cfg(test)]
        evaluation_us: None,
    });
    if let Some((available, old_driver, init_result)) = rr_missing {
        tracing::info!(
            "DLSS: Ray Reconstruction is not available (SuperSamplingDenoising.Available {available:?}, \
             NeedsUpdatedDriver {old_driver:?}, FeatureInitResult {}); super resolution answers alone",
            init_result_text(init_result)
        );
    }
    // Once NGX is set: DLSS is ready from then on, which this asks.
    crate::rr::set_available(rr_available);
    Ok(format!(
        "NGX core {core}, model folder {}, super resolution {presets}, parameter maps with {}{}, Ray Reconstruction {}",
        model.as_deref().unwrap_or("none (the program's own)"),
        layout.name,
        if negate_jitter { ", jitter negated (LARP_DLSS_JITTER=negate)" } else { "" },
        if rr_available { format!("available, {}", rr_preset_says(rr_preset)) } else { "not available".to_owned() }
    ))
}

/// `LARP_DLSS_JITTER=negate`, as [`larp_core::switch::word`] reads it.
fn parse_negate_jitter(value: Option<&str>) -> bool {
    let value = value.map(std::ffi::OsStr::new);
    larp_core::switch::word_in("LARP_DLSS_JITTER", value, &["negate"]).is_some()
}

/// The title's mode pick went through the detour: `picked` is what the
/// title's function gave, `answered` what the title is told.
pub fn mode_picked(picked: u32, answered: u32) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if picked != answered && !SAID.swap(true, Relaxed) {
        tracing::debug!(picked, answered, "upscaler: the title's mode pick answered with FidelityFX in place of its own, run by DLSS or FSR");
    }
    FORCED.fetch_add(u64::from(picked != answered), Relaxed);
}

/// A DLSS feature and the parameter map it is evaluated with. Released
/// when the last share goes: the context's, and each host list's that made
/// or evaluated it ([`crate::host::HostList::hold`]), let go once it has run.
struct Feature {
    handle: usize,
    params: usize,
    /// Read and written under the NGX lock, together with the evaluation.
    /// Each feature keeps its own: a dispatch the other kind answered is one
    /// this feature missed, so a switch between super resolution and ray
    /// reconstruction (either way, for one frame too) starts the feature
    /// that takes over anew.
    history: crate::ffx::History,
    /// Start of this feature's last evaluation, under the same NGX lock as `history`.
    last_evaluation_us: AtomicU64,
    /// Per-feature RR history invalidation token shared with every deferred
    /// prelude recorded for this feature so a skipped prelude on one context
    /// restarts only this feature's history.
    rr_history: crate::rr::HistoryToken,
}

/// The two NGX features a context can evaluate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FeatureKind {
    SuperResolution,
    RayReconstruction,
}

/// What a feature is made for, or a dispatch asks of one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shape {
    kind: FeatureKind,
    /// The render size a dispatch renders at; a feature's is the most it
    /// takes (super resolution) or the only one (ray reconstruction).
    render: [u32; 2],
    output: [u32; 2],
    /// The mode (`PerfQualityValue`), which picks super resolution's preset.
    quality: i32,
    /// Finds the exposure itself (the context's flag, or a dispatch without
    /// an exposure texture).
    auto_exposure: bool,
}

/// Whether a render size is at most its output on both sides. NGX refuses a
/// feature made for a larger one, and a feature cannot be given more than it
/// was made for, so a dispatch of such a size is not passed to NGX.
fn fits_output(render: [u32; 2], output: [u32; 2]) -> bool {
    render[0] <= output[0] && render[1] <= output[1]
}

/// Whether a feature made for `made` evaluates a dispatch that asks
/// `asked`: the same kind, output and mode, a render size it takes, and its
/// own exposure where the dispatch gives none. Super resolution renders any
/// part of the size it was made for; ray reconstruction has no render
/// subrects, so that size alone.
fn feature_fits(made: Shape, asked: Shape) -> bool {
    let render = match made.kind {
        FeatureKind::SuperResolution => asked.render[0] <= made.render[0] && asked.render[1] <= made.render[1],
        FeatureKind::RayReconstruction => asked.render == made.render,
    };
    made.kind == asked.kind
        && made.output == asked.output
        && render
        && made.quality == asked.quality
        && (made.auto_exposure || !asked.auto_exposure)
}

/// The shape to make a feature for, in place of one made for `prev`, so that
/// it takes a dispatch that asks `asked` (whose render size is at most its
/// output: [`fits_output`]). Super resolution's render sides each only grow
/// within one output size and mode, so a dynamic resolution that changes both
/// sides does not make the feature again at every swing, and are never more
/// than the output. Ray reconstruction is made for the size asked.
fn feature_shape_for_create(prev: Option<Shape>, asked: Shape) -> Shape {
    if asked.kind == FeatureKind::RayReconstruction {
        return asked;
    }
    let kept = prev
        .filter(|made| made.kind == asked.kind && made.output == asked.output && made.quality == asked.quality);
    let render = std::array::from_fn(|i| {
        kept.map_or(0, |made| made.render[i]).max(asked.render[i]).min(asked.output[i])
    });
    Shape { render, ..asked }
}

/// What a context has of one kind of NGX's features: the one (an `F`) it
/// evaluates.
enum Slot<F> {
    Empty,
    Made(Shape, Arc<F>),
    /// The last request NGX refused, kept until its retry or another shape.
    Refused(Shape),
}

/// What a context's [`Slot`] has for a dispatch.
enum Found<F> {
    Fits(Arc<F>),
    Refused,
    /// A feature of this shape is to be made.
    Missing(Shape),
}

impl<F> Slot<F> {
    fn find(&self, asked: Shape) -> Found<F> {
        match self {
            Slot::Made(made, feature) if feature_fits(*made, asked) => Found::Fits(feature.clone()),
            Slot::Made(made, _) => Found::Missing(feature_shape_for_create(Some(*made), asked)),
            Slot::Refused(refused) if *refused == feature_shape_for_create(None, asked) => Found::Refused,
            Slot::Refused(_) | Slot::Empty => Found::Missing(feature_shape_for_create(None, asked)),
        }
    }
}

/// The feature in `slot` for a dispatch that asks `asked`, made by `make` for
/// the shape it is given if there is none that fits, and whether `make` ran.
/// None: NGX refuses it.
///
/// `make` runs under `ngx` alone (NGX's calls are serialised), never under
/// the slot's lock. The order of the two is `ngx`, then `slot`, and the slot
/// is looked at again under `ngx`: of two lists that miss at once the second
/// finds what the first made. The feature replaced goes after both are let
/// go, because its release takes `ngx` ([`Feature`]'s `Drop`).
fn find_or_make<F>(
    slot: &Mutex<Slot<F>>,
    ngx: &Mutex<()>,
    asked: Shape,
    counts: Option<(&AtomicU32, &AtomicU32)>,
    make: impl FnOnce(Shape) -> Option<F>,
) -> (Option<Arc<F>>, bool) {
    let find = || slot.lock().unwrap_or_else(|e| e.into_inner()).find(asked);
    match find() {
        Found::Fits(feature) => return (Some(feature), false),
        Found::Refused => return (None, false),
        Found::Missing(_) => {}
    }
    let (feature, replaced) = {
        let _held = ngx.lock().unwrap_or_else(|e| e.into_inner());
        let shape = match find() {
            Found::Fits(feature) => return (Some(feature), false),
            Found::Refused => return (None, false),
            Found::Missing(shape) => shape,
        };
        let feature = make(shape).map(Arc::new);
        let now = match &feature {
            Some(feature) => Slot::Made(shape, feature.clone()),
            None => Slot::Refused(shape),
        };
        // Publish the answer and its wait together. An older list returning
        // from this function must not restart a newer refusal's wait.
        let mut current = slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((refusals, waited)) = counts {
            if feature.is_some() {
                refusals.store(0, Relaxed);
            } else {
                refusals.fetch_add(1, Relaxed);
            }
            waited.store(0, Relaxed);
        }
        let replaced = std::mem::replace(&mut *current, now);
        (feature, replaced)
    };
    drop(replaced);
    (feature, true)
}

impl Drop for Feature {
    fn drop(&mut self) {
        // (Not where NGX is lost: the feature stays as it is to the end.)
        let Some(ngx) = ngx() else { return };
        let Some(_held) = lock() else { return };
        // SAFETY: a handle and a map from the core, used by nothing that is
        // still to run (every list that evaluated it held a share).
        unsafe {
            let result = (ngx.release)(self.handle as *mut c_void);
            if !succeeded(result) {
                tracing::warn!(result = %result_text(result), "DLSS: a feature could not be released");
            }
            (ngx.destroy)(self.params as *mut Params);
        }
        RELEASED.fetch_add(1, Relaxed);
    }
}

/// What a context answers the title's dispatches with: fixed when the
/// context is made, since the title makes a new one at every frame reset
/// and a change of upscaler is taken there.
enum Answer {
    /// NGX's features, evaluated here.
    Dlss,
    /// AMD's runtime's side ([`crate::fsr`]): FSR or DittoSR.
    Fsr(crate::fsr::Context),
    /// Intel's library's side ([`crate::xess`]).
    Xess(crate::xess::Context),
}

impl Answer {
    /// Whether NGX answers: its jitter sign, its least jitter phases and
    /// its count of contexts ([`DLSS_CONTEXTS`]) go by this.
    fn is_dlss(&self) -> bool {
        matches!(self, Answer::Dlss)
    }

    /// Its name in the log.
    fn name(&self) -> &'static str {
        match self {
            Answer::Dlss => "DLSS",
            Answer::Fsr(_) => "FSR",
            Answer::Xess(_) => "XeSS",
        }
    }
}

/// A context the title made.
struct Context {
    flags: u32,
    max_render: [u32; 2],
    max_upscale: [u32; 2],
    /// Super resolution's feature and ray reconstruction's, apart: one
    /// refused never keeps the other from being made. Each held for a look
    /// or a swap only, never across a call into NGX ([`find_or_make`]).
    sr: Mutex<Slot<Feature>>,
    rr: Mutex<Slot<Feature>>,
    /// Ray reconstruction may have left something on this context
    /// ([`leave_ray_reconstruction`]); counted in [`RR_HOLDERS`].
    rr_held: AtomicBool,
    /// Dispatches in a row upscaled with ray reconstruction.
    rr_streak: AtomicU32,
    /// NGX's refusals of ray reconstruction in a row, and the dispatches
    /// since the last one ([`waiting`]).
    rr_refusals: AtomicU32,
    rr_refused_for: AtomicU32,
    /// The same of super resolution.
    sr_refusals: AtomicU32,
    sr_refused_for: AtomicU32,
    /// Super resolution's feature was let go for ray reconstruction
    /// ([`should_release_sr`]): its next making counts in `sr_remade`.
    sr_released_for_rr: AtomicBool,
    /// How often super resolution's feature was made again after that.
    sr_remade: AtomicU32,
    /// The render and output size of the last dispatch, a side in each half.
    sizes: [AtomicU64; 2],
    /// Includes dispatches for which the title's list or inputs were unavailable.
    dispatches: AtomicU64,
    /// What answers its dispatches.
    answer: Answer,
}

impl Context {
    /// A context as the title makes it, with no feature yet.
    fn new(flags: u32, max_render: [u32; 2], max_upscale: [u32; 2], answer: Answer) -> Context {
        Context {
            flags,
            max_render,
            max_upscale,
            sr: Mutex::new(Slot::Empty),
            rr: Mutex::new(Slot::Empty),
            rr_held: AtomicBool::new(false),
            rr_streak: AtomicU32::new(0),
            rr_refusals: AtomicU32::new(0),
            rr_refused_for: AtomicU32::new(0),
            sr_refusals: AtomicU32::new(0),
            sr_refused_for: AtomicU32::new(0),
            sr_released_for_rr: AtomicBool::new(false),
            sr_remade: AtomicU32::new(0),
            sizes: Default::default(),
            dispatches: AtomicU64::new(0),
            answer,
        }
    }

    fn retry_counts(&self, kind: FeatureKind) -> (&AtomicU32, &AtomicU32) {
        match kind {
            FeatureKind::SuperResolution => (&self.sr_refusals, &self.sr_refused_for),
            FeatureKind::RayReconstruction => (&self.rr_refusals, &self.rr_refused_for),
        }
    }

    /// Notes the sizes of a dispatch: whether they are others than the last
    /// one's (the first one's always are).
    fn resized(&self, render: [u32; 2], output: [u32; 2]) -> bool {
        let packed = |[w, h]: [u32; 2]| u64::from(w) << 32 | u64::from(h);
        let changed = |at: &AtomicU64, now| at.swap(now, Relaxed) != now;
        changed(&self.sizes[0], packed(render)) | changed(&self.sizes[1], packed(output))
    }
}

/// The contexts ray reconstruction left something on ([`Context`]
/// `rr_held`): with the last of them the guides go.
static RR_HOLDERS: AtomicUsize = AtomicUsize::new(0);

/// The contexts DLSS answers that the title has now ([`retire`]).
static DLSS_CONTEXTS: AtomicUsize = AtomicUsize::new(0);

/// Dispatches in a row upscaled with ray reconstruction before super
/// resolution's feature may be let go (a few seconds), and every how many
/// such dispatches the card's room is looked at again.
const SR_RELEASE_AFTER: u32 = 240;
/// With this much of the card free, both features stay.
const SR_KEEP_BOTH_ROOM_BYTES: u64 = 2 << 30;
/// Super resolution's feature made again this often after it was let go (ray
/// reconstruction falls back again and again): it stays from then on.
const SR_RELEASE_STICKY_REMADE: u32 = 3;

/// Whether super resolution's feature is let go while ray reconstruction
/// answers: after [`SR_RELEASE_AFTER`] dispatches in a row with it, while the
/// context did not make it again [`SR_RELEASE_STICKY_REMADE`] times, and with
/// less than [`SR_KEEP_BOTH_ROOM_BYTES`] of the card free. Not where what is
/// free is not known: that is no sign of a full card, and the next frame
/// without guides would stall on making the feature again. Nor while a frame
/// went without ray reconstruction for want of room for its guides not long
/// ago (`guides_refused`, [`crate::rr::guides_refused_for_memory`]): on such
/// a card that comes again, and super resolution has to be there for it.
fn should_release_sr(headroom: Option<u64>, rr_streak: u32, remade: u32, guides_refused: bool) -> bool {
    !guides_refused
        && rr_streak >= SR_RELEASE_AFTER
        && remade < SR_RELEASE_STICKY_REMADE
        && headroom.is_some_and(|room| room < SR_KEEP_BOTH_ROOM_BYTES)
}

/// Since the start: features made and released, the detour's answers that
/// were not the title's.
static CREATED: AtomicU64 = AtomicU64::new(0);
static RELEASED: AtomicU64 = AtomicU64::new(0);
static FORCED: AtomicU64 = AtomicU64::new(0);
/// Since the last report: evaluations, failed evaluations or creations,
/// resets asked, dispatches with nothing recorded (no host list or
/// resource), dispatches without an exposure texture, queries by type
/// (phase count, jitter, memory, other), and descriptions not known.
static EVALUATED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static RESETS: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static NO_EXPOSURE: AtomicU64 = AtomicU64::new(0);
/// Diagnostics, since the last report: dispatches whose reactive mask NGX was
/// not given ([`MaskUse::Left`]), and DLSS dispatches with a scalar (jitter,
/// motion vector scale, pre-exposure, frame time) not finite or of a sign
/// none has, replaced.
#[cfg(feature = "diagnostics")]
static MISSING_REACTIVE: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "diagnostics")]
static SANITIZED_SCALARS: AtomicU64 = AtomicU64::new(0);
static QUERIES: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// The last dispatch's render and output size.
static SIZES: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];
/// The frames the title has upscaled its view in without a break.
static VIEWED: Mutex<Option<Viewed>> = Mutex::new(None);

/// A run of frames with a dispatch in each: its first and its last frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Viewed {
    first: u64,
    last: u64,
}

impl Viewed {
    /// More frames than this without a dispatch end the run: the title shows something else (a
    /// loading screen, its map) and draws its view anew after it. A list is recorded a frame or
    /// two apart from the frame counted now.
    const BREAK: u64 = 4;
    /// The frames after which a run is the title's view as it is played, and no longer the first
    /// frames behind a loading screen.
    const SETTLED: u64 = 60;

    /// The run after a dispatch in `frame`.
    fn after(run: Option<Self>, frame: u64) -> Self {
        match run {
            Some(run) if frame.saturating_sub(run.last) <= Self::BREAK => Self { last: run.last.max(frame), ..run },
            _ => Self { first: frame, last: frame },
        }
    }

    /// Whether `frame` is one of a settled run.
    fn settled(self, frame: u64) -> bool {
        frame.saturating_sub(self.last) <= Self::BREAK && self.last - self.first >= Self::SETTLED
    }
}

/// The render size of the view the title upscales in every frame, while it does so for some time
/// already ([`Viewed`]). The upscaler puts each frame together from a new one of that size, with a
/// new jitter, so whatever the title draws into targets of that size it draws again in the next
/// frame. `None` without a dispatch, as with the title's own upscaler.
pub(crate) fn settled_view(frame: u64) -> Option<[u32; 2]> {
    let run = (*VIEWED.lock().unwrap_or_else(|e| e.into_inner()))?;
    let size = [SIZES[0].load(Relaxed), SIZES[1].load(Relaxed)];
    (run.settled(frame) && !size.contains(&0)).then_some(size)
}

/// Upscaled frames so far, super resolution's and ray reconstruction's (a diagnostics build's
/// reports begin the count anew).
pub(crate) fn evaluated() -> u64 {
    EVALUATED.load(Relaxed)
}
/// The jitter passed since the last report: x and y, least and most.
static JITTER: Mutex<Option<[f32; 4]>> = Mutex::new(None);
/// Diagnostics: the pre-exposures since the last report.
#[cfg(feature = "diagnostics")]
static PRE_EXPOSURES: Mutex<PreExposures> = Mutex::new(PreExposures { title: None, not_finite: 0, given: None });

/// Diagnostics: the pre-exposure as the title's dispatches have it, and as NGX
/// was given it, kept apart: one that cannot be used is replaced on the way
/// ([`crate::ffx::sanitize_pre_exposure`]).
#[cfg(any(feature = "diagnostics", test))]
#[derive(Default)]
struct PreExposures {
    /// Least and most of the finite ones in the title's dispatches, to DLSS
    /// or FSR.
    title: Option<[f32; 2]>,
    /// How many of the title's were not finite.
    not_finite: u64,
    /// Least and most of those DLSS was evaluated with.
    given: Option<[f32; 2]>,
}

#[cfg(any(feature = "diagnostics", test))]
impl PreExposures {
    fn widened(range: Option<[f32; 2]>, v: f32) -> Option<[f32; 2]> {
        Some(range.map_or([v, v], |[least, most]| [least.min(v), most.max(v)]))
    }

    /// The title's dispatch has `v`.
    fn title_has(&mut self, v: f32) {
        if v.is_finite() {
            self.title = Self::widened(self.title, v);
        } else {
            self.not_finite += 1;
        }
    }

    /// DLSS was evaluated with `v`.
    fn dlss_got(&mut self, v: f32) {
        self.given = Self::widened(self.given, v);
    }
}

#[cfg(any(feature = "diagnostics", test))]
impl std::fmt::Display for PreExposures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let range = |range: Option<[f32; 2]>| range.map_or("none".to_owned(), |[least, most]| format!("{least}..{most}"));
        write!(
            f,
            "pre-exposure in the title's dispatches {}, {} not finite, given to DLSS {}",
            range(self.title),
            self.not_finite,
            range(self.given)
        )
    }
}

/// Diagnostics: what a dispatch asks, as far as it stays the same from
/// frame to frame: the seven resources (colour, depth, motion vectors,
/// exposure, reactive mask, transparency and composition mask, output), the
/// render and output sizes, a reset, and whether the pre-exposure and the
/// frame's time are finite and above 0.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Asked {
    resources: [usize; 7],
    sizes: [u32; 4],
    reset: bool,
    sound: [bool; 2],
}

/// Diagnostics: a line at each dispatch that asks something other than the
/// one before it ([`Asked`]), the first 200: the log then has the frame at
/// which the title changed a resource, asked a reset or passed a value no
/// evaluation can use (a picture that goes black and stays so after a
/// change of scene is one of these, or is not the upscaler's).
#[cfg(feature = "diagnostics")]
fn asked(now: Asked, pre_exposure: f32, frame_ms: f32) {
    static LAST: Mutex<Option<Asked>> = Mutex::new(None);
    static SAID: AtomicU64 = AtomicU64::new(0);
    PRE_EXPOSURES.lock().unwrap_or_else(|e| e.into_inner()).title_has(pre_exposure);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last == Some(now) {
        return;
    }
    let first = last.is_none();
    *last = Some(now);
    drop(last);
    if first || SAID.fetch_add(1, Relaxed) >= 200 {
        return;
    }
    let [colour, depth, vectors, exposure, reactive, transparency, output] = now.resources;
    tracing::debug!(
        frame = crate::frame::current(),
        colour = format_args!("{colour:#x}"),
        depth = format_args!("{depth:#x}"),
        motion_vectors = format_args!("{vectors:#x}"),
        exposure = format_args!("{exposure:#x}"),
        reactive = format_args!("{reactive:#x}"),
        transparency = format_args!("{transparency:#x}"),
        output = format_args!("{output:#x}"),
        render = format_args!("{}x{}", now.sizes[0], now.sizes[1]),
        upscale = format_args!("{}x{}", now.sizes[2], now.sizes[3]),
        reset = now.reset,
        pre_exposure,
        frame_ms,
        "upscaler: a dispatch asks other than the one before it"
    );
}

fn header_type(desc: *const u8) -> u64 {
    // SAFETY: the title passes a description, its type first.
    unsafe { desc.cast::<u64>().read_unaligned() }
}

fn read<T: Copy>(desc: *const u8, offset: usize) -> T {
    // SAFETY: a field of the description the title passed, by the layout
    // of `ffx_upscale.h`.
    unsafe { desc.add(offset).cast::<T>().read_unaligned() }
}

/// `ffxCreateContext(context, description, allocator)`: a context for the
/// upscaler taken ([`upscaler_of`]), fixed for its life; with the title's
/// own taken (the title took the FidelityFX path itself), for the default.
/// A context is written whatever the runtime answered: the title does not
/// test the result (`gctx_ffx_fsr_create_context_q`).
pub extern "system" fn create_context(context: *mut *mut c_void, desc: *const u8, _alloc: *const c_void) -> u32 {
    let _zone = larp_tracy::zone!("upscaler: create context");
    if context.is_null() || desc.is_null() {
        return FFX_PARAMETER;
    }
    if header_type(desc) != CREATE_UPSCALE {
        once_unknown("create", header_type(desc));
        return FFX_UNKNOWN_DESCTYPE;
    }
    let upscaler = match upscaler_of(taken()) {
        OWN => [DLSS, FSR, DITTO].into_iter().find(|&u| ready(u)).unwrap_or(DLSS),
        u => u,
    };
    let (answer, code) = match upscaler {
        FSR | DITTO => {
            let library = if upscaler == DITTO { crate::ffx::Library::Ditto } else { crate::ffx::Library::Amd };
            let (fsr, code) = crate::fsr::create(library, desc);
            (Answer::Fsr(fsr), code)
        }
        // Nothing is asked of the library until the first dispatch.
        XESS => (Answer::Xess(crate::xess::create()), FFX_OK),
        _ => (Answer::Dlss, FFX_OK),
    };
    let ctx = Context::new(
        read(desc, 0x10),
        [read(desc, 0x14), read(desc, 0x18)],
        [read(desc, 0x1C), read(desc, 0x20)],
        answer,
    );
    tracing::info!(
        upscaler = name(upscaler),
        flags = format_args!("{:#x}", ctx.flags),
        hdr = ctx.flags & FFX_HDR != 0,
        depth_inverted = ctx.flags & FFX_DEPTH_INVERTED != 0,
        auto_exposure = ctx.flags & FFX_AUTO_EXPOSURE != 0,
        max_render = format_args!("{}x{}", ctx.max_render[0], ctx.max_render[1]),
        max_upscale = format_args!("{}x{}", ctx.max_upscale[0], ctx.max_upscale[1]),
        "upscaler: the title made its FidelityFX context"
    );
    if ctx.answer.is_dlss() {
        DLSS_CONTEXTS.fetch_add(1, Relaxed);
    }
    // SAFETY: the title's slot for the context.
    unsafe { context.write(Box::into_raw(Box::new(ctx)).cast()) };
    code
}

/// `ffxDestroyContext(context, allocator)`.
pub extern "system" fn destroy_context(context: *mut *mut c_void, _alloc: *const c_void) -> u32 {
    if context.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: the title's slot, holding what `create_context` wrote.
    let ctx = unsafe { context.read() };
    if ctx.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: made by `create_context`; the title destroys it once.
    let ctx = unsafe { Box::from_raw(ctx.cast::<Context>()) };
    retire(&ctx, &RR_HOLDERS, &DLSS_CONTEXTS);
    drop(ctx);
    // SAFETY: the title's slot.
    unsafe { context.write(std::ptr::null_mut()) };
    tracing::debug!("upscaler: the title destroyed its FidelityFX context");
    FFX_OK
}

/// FSR's Halton number (`ffx_fsr3upscaler.cpp` `halton`).
fn halton(index: i32, base: i32) -> f32 {
    let (mut f, mut result) = (1.0f32, 0.0f32);
    let mut current = index;
    while current > 0 {
        f /= base as f32;
        result += f * (current % base) as f32;
        current = (current as f32 / base as f32).floor() as i32;
    }
    result
}

/// `ffxQuery(context, description)`: on an FSR context the runtime's
/// answer ([`crate::fsr::query`]), else answered here.
pub extern "system" fn query(context: *mut *mut c_void, desc: *mut u8) -> u32 {
    if desc.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: the title's slot, holding what `create_context` wrote.
    let ctx = if context.is_null() { std::ptr::null_mut() } else { unsafe { context.read() } };
    let mut dlss = upscaler() == DLSS;
    if !ctx.is_null() {
        // SAFETY: made by `create_context`, alive until the title destroys
        // it.
        let ctx = unsafe { &*ctx.cast::<Context>() };
        dlss = ctx.answer.is_dlss();
        if let Answer::Fsr(fsr) = &ctx.answer
            && let Some(code) = crate::fsr::query(fsr, desc)
        {
            let i = match header_type(desc) {
                QUERY_PHASE_COUNT => 0,
                QUERY_JITTER_OFFSET => 1,
                _ => 2,
            };
            QUERIES[i].fetch_add(1, Relaxed);
            return code;
        }
    }
    let desc = desc.cast_const();
    match header_type(desc) {
        QUERY_PHASE_COUNT => {
            QUERIES[0].fetch_add(1, Relaxed);
            let render: u32 = read(desc, 0x10);
            let display: u32 = read(desc, 0x14);
            let out: *mut i32 = read(desc, 0x18);
            if render == 0 || out.is_null() {
                return FFX_PARAMETER;
            }
            let count = jitter_phase_count(render, display).max(least_phases(dlss, crate::rr::active()));
            // SAFETY: the title's out pointer.
            unsafe { out.write(count) };
            FFX_OK
        }
        QUERY_JITTER_OFFSET => {
            QUERIES[1].fetch_add(1, Relaxed);
            let index: i32 = read(desc, 0x10);
            let count: i32 = read(desc, 0x14);
            let (x, y): (*mut f32, *mut f32) = (read(desc, 0x18), read(desc, 0x20));
            if count <= 0 || x.is_null() || y.is_null() {
                return FFX_PARAMETER;
            }
            let i = index.rem_euclid(count) + 1;
            // SAFETY: the title's out pointers.
            unsafe {
                x.write(halton(i, 2) - 0.5);
                y.write(halton(i, 3) - 0.5);
            }
            FFX_OK
        }
        QUERY_GPU_MEMORY => {
            QUERIES[2].fetch_add(1, Relaxed);
            let out: *mut u64 = read(desc, 0x10);
            if out.is_null() {
                return FFX_PARAMETER;
            }
            // SAFETY: `FfxApiEffectMemoryUsage`: total, aliasable.
            unsafe {
                out.write_unaligned(0);
                out.add(1).write_unaligned(0);
            }
            FFX_OK
        }
        other => {
            QUERIES[3].fetch_add(1, Relaxed);
            once_unknown("query", other);
            FFX_UNKNOWN_DESCTYPE
        }
    }
}

/// Halton jitter phase count for a render-to-display width ratio, matching
/// NVIDIA DLSS Programming Guide section 3.7.1 and FidelityFX FSR2/FSR3:
/// `ceil(8 * (display / render)^2)`, clamped to at least 1.
fn jitter_phase_count(render: u32, display: u32) -> i32 {
    if render == 0 || display == 0 {
        return 1;
    }
    let ratio = f64::from(display) / f64::from(render);
    (8.0 * ratio * ratio).ceil().clamp(1.0, f64::from(i32::MAX)) as i32
}

/// The fewest jitter positions the upscaler is to get, whatever the ratio:
/// NVIDIA asks for "at least 16 jitter phases" (DLSS Programming Guide
/// 310.6.0, section 2.2) and, for ray reconstruction, for "many more jitter
/// positions (at least 32)" (DLSS-RR Integration Guide, section 3.6). FSR
/// names none.
fn least_phases(dlss: bool, ray_reconstruction: bool) -> i32 {
    match (dlss, ray_reconstruction) {
        (false, _) => 1,
        (true, false) => 16,
        (true, true) => 32,
    }
}

fn once_unknown(call: &str, kind: u64) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::warn!(call, kind = format_args!("{kind:#x}"), "DLSS: a FidelityFX description of a kind not answered (said once)");
    }
}

fn once_failed(what: &str, result: u32) {
    FAILED.fetch_add(1, Relaxed);
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::error!(
            what,
            result = %result_text(result),
            "DLSS: a call failed; the title's picture is not DLSS's (said once; counted)"
        );
    }
}

/// As [`once_failed`] for ray reconstruction's feature, whose failures leave
/// the picture to super resolution.
fn once_rr_failed(what: &str, result: u32) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::warn!(
            what,
            result = %result_text(result),
            "DLSS: a call for Ray Reconstruction failed; super resolution answers the frame (said once)"
        );
    }
}

/// The perf-quality value for a render-to-output ratio. A size on the
/// title's grid ([`larp_core::upscale::GRID`]) lies a little to either side
/// of its mode's ratio. Ultra Quality (0.77) is asked as Quality: NGX does
/// not take its own value for it (`PQ_ULTRA_QUALITY`) at creation.
fn perf_quality(ratio: f32) -> i32 {
    match ratio {
        r if r >= 0.98 => PQ_DLAA,
        r if r >= 0.65 => PQ_MAX_QUALITY, // 0.667
        r if r >= 0.57 => PQ_BALANCED,    // 0.58
        r if r >= 0.49 => PQ_MAX_PERF,    // 0.5
        _ => PQ_ULTRA_PERFORMANCE,        // 0.333
    }
}

/// Makes a feature of `shape`'s kind on `list`, for its render size (super
/// resolution: up to it), output size and mode.
fn make_feature(ngx: &Ngx, ctx: &Context, list: *mut c_void, shape: Shape) -> Option<Feature> {
    let Shape { kind, render, output, quality, auto_exposure } = shape;
    let (named, failed): (_, fn(&str, u32)) = match kind {
        FeatureKind::SuperResolution => ("DLSS", once_failed),
        FeatureKind::RayReconstruction => ("DLSS Ray Reconstruction", once_rr_failed),
    };
    let _zone = larp_tracy::zone!("upscaler: make the feature");
    let mut params = std::ptr::null_mut();
    // SAFETY: the export; it writes the map's pointer.
    let result = unsafe { (ngx.allocate)(&mut params) };
    if !succeeded(result) || params.is_null() {
        failed("allocating a parameter map", result);
        return None;
    }
    let map = Map { params, layout: ngx.layout };
    let mut flags = 0;
    if ctx.flags & FFX_HDR != 0 {
        flags |= DLSS_IS_HDR;
    }
    if ctx.flags & FFX_DISPLAY_RESOLUTION_MV == 0 {
        flags |= DLSS_MV_LOW_RES;
    }
    if ctx.flags & FFX_MV_JITTERED != 0 {
        flags |= DLSS_MV_JITTERED;
    }
    if ctx.flags & FFX_DEPTH_INVERTED != 0 {
        flags |= DLSS_DEPTH_INVERTED;
    }
    if auto_exposure {
        flags |= DLSS_AUTO_EXPOSURE;
    }
    map.set_u32(c"CreationNodeMask", 1);
    map.set_u32(c"VisibilityNodeMask", 1);
    map.set_u32(c"Width", render[0]);
    map.set_u32(c"Height", render[1]);
    map.set_u32(c"OutWidth", output[0]);
    map.set_u32(c"OutHeight", output[1]);
    map.set_i32(c"PerfQualityValue", quality);
    map.set_i32(c"DLSS.Feature.Create.Flags", flags);
    map.set_i32(c"DLSS.Enable.Output.Subrects", 0);
    map.set_i32(c"FreeMemOnReleaseFeature", 1);
    // Every mode's hint, each with its own preset: NGX reads the one of the
    // mode the feature is made for.
    const MODES: [i32; 6] =
        [PQ_DLAA, PQ_MAX_QUALITY, PQ_BALANCED, PQ_MAX_PERF, PQ_ULTRA_PERFORMANCE, PQ_ULTRA_QUALITY];
    let (number, hints) = match kind {
        FeatureKind::SuperResolution => (
            NGX_FEATURE_SUPER_SAMPLING,
            [
                c"DLSS.Hint.Render.Preset.DLAA",
                c"DLSS.Hint.Render.Preset.Quality",
                c"DLSS.Hint.Render.Preset.Balanced",
                c"DLSS.Hint.Render.Preset.Performance",
                c"DLSS.Hint.Render.Preset.UltraPerformance",
                c"DLSS.Hint.Render.Preset.UltraQuality",
            ],
        ),
        FeatureKind::RayReconstruction => {
            map.set_i32(c"DLSS.Denoise.Mode", RR_DENOISE_MODE_DL_UNIFIED);
            map.set_u32(c"DLSS.Roughness.Mode", RR_ROUGHNESS_MODE_PACKED);
            map.set_u32(c"DLSS.Use.HW.Depth", RR_DEPTH_TYPE_HW);
            (
                NGX_FEATURE_RAY_RECONSTRUCTION,
                [
                    c"RayReconstruction.Hint.Render.Preset.DLAA",
                    c"RayReconstruction.Hint.Render.Preset.Quality",
                    c"RayReconstruction.Hint.Render.Preset.Balanced",
                    c"RayReconstruction.Hint.Render.Preset.Performance",
                    c"RayReconstruction.Hint.Render.Preset.UltraPerformance",
                    c"RayReconstruction.Hint.Render.Preset.UltraQuality",
                ],
            )
        }
    };
    for (hint, mode) in hints.into_iter().zip(MODES) {
        map.set_u32(hint, ngx.preset_for(kind, mode));
    }
    let mut handle = std::ptr::null_mut();
    // (What the feature takes of the card is in no pool of the account:
    // the system's figures around its making say it.)
    let memory = |when: &str| {
        if let Some(host) = crate::host::host_if_initialized() {
            host.log_video_memory(&format!("right {when} the {named} feature is made"));
        }
    };
    memory("before");
    // SAFETY: an open host list, a map of the core's and its out pointer.
    let result = unsafe { (ngx.create)(list, number, params, &mut handle) };
    memory("after");
    if !succeeded(result) || handle.is_null() {
        // SAFETY: a map from `allocate`.
        unsafe { (ngx.destroy)(params) };
        failed("creating the feature", result);
        if refused_for_run(kind, result, SR_MADE.load(Relaxed)) {
            dlss_refused(result);
        }
        return None;
    }
    CREATED.fetch_add(1, Relaxed);
    if kind == FeatureKind::SuperResolution {
        SR_MADE.store(true, Relaxed);
    }
    tracing::info!(
        render = format_args!("{}x{}", render[0], render[1]),
        output = format_args!("{}x{}", output[0], output[1]),
        perf_quality = quality,
        preset = preset_name(ngx.preset_for(kind, quality)),
        flags = format_args!("{flags:#x}"),
        "{named}: feature made"
    );
    Some(Feature {
        handle: handle as usize,
        params: params as usize,
        history: crate::ffx::History::default(),
        last_evaluation_us: AtomicU64::new(0),
        rr_history: crate::rr::HistoryToken::new(),
    })
}

/// A title resource's host copy, made readable as a draw's shader view is
/// (`draw.rs` `readable`): the title hands its upscaler inputs in a layout
/// shaders read them in.
fn input(list: &crate::host::HostList, resource: This) -> Option<*mut c_void> {
    input_resource(list, resource).map(ID3D12Resource::as_raw)
}

/// As [`input`], the host copy itself (for [`crate::fsr`]).
pub(crate) fn input_resource<'a>(list: &crate::host::HostList, resource: This) -> Option<&'a ID3D12Resource> {
    if resource.is_null() {
        return None;
    }
    let placed = place(list, resource);
    read_by_shaders(list, resource, placed);
    crate::resource::host_resource(resource)
}

/// Whether an input is a view the title placed in the memory of another
/// texture (`crate::resource::alias_of`). On the host it is a texture of its
/// own, which a copy brings up to date (`crate::texture::alias`). It rests in
/// the common layout, which holds both that copy's write and a shader's read,
/// and the title's barriers do not name it: it is never moved for an
/// evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placed {
    No,
    /// Holds what the host wrote to the texture it is placed in.
    Current,
    /// The copy could not be made: it holds something older.
    Stale,
}

/// Brings input `resource` up to date if it is a placed view. The copy is
/// recorded here, in the layouts the title left, so this comes before any
/// input is moved.
fn place(list: &crate::host::HostList, resource: This) -> Placed {
    match crate::resource::alias_of(resource) {
        None => Placed::No,
        Some(source) if crate::texture::alias(list, resource, source) => Placed::Current,
        Some(_) => Placed::Stale,
    }
}

/// Notes that compute shaders read input `resource` from here on, in the
/// layout it then is in.
fn read_by_shaders(list: &crate::host::HostList, resource: This, placed: Placed) {
    const NON_PIXEL_SHADER_RESOURCE: u32 = 0x40;
    #[cfg(feature = "diagnostics")]
    if placed != Placed::Current
        && let Some(t) = crate::resource::host_resource(resource)
        && crate::texture::title_written(t)
    {
        crate::texture::used(resource);
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = placed;
    crate::list::uses(list, resource, NON_PIXEL_SHADER_RESOURCE);
}

/// The output's host copy: the title hands its upscaler an output in the
/// unordered access layout.
fn output(list: &crate::host::HostList, resource: This) -> Option<*mut c_void> {
    output_resource(list, resource).map(ID3D12Resource::as_raw)
}

/// As [`output`], the host copy itself (for [`crate::fsr`]).
pub(crate) fn output_resource<'a>(list: &crate::host::HostList, resource: This) -> Option<&'a ID3D12Resource> {
    const UNORDERED_ACCESS: u32 = 0x8;
    if resource.is_null() {
        return None;
    }
    crate::list::uses(list, resource, UNORDERED_ACCESS);
    crate::resource::host_resource(resource)
}

/// Where the dispatch description (`ffx_upscale.h`) names the reactive mask
/// and the transparency and composition mask: an `FfxApiResource` each,
/// 0x30 bytes apart from colour at 0x18. DLSS has no input for the second
/// (the diagnostics name it).
const REACTIVE: usize = 0xD8;
#[cfg(feature = "diagnostics")]
const TRANSPARENCY: usize = 0x108;
const _: () = {
    assert!(std::mem::size_of::<crate::ffx::Resource>() == 0x30);
    assert!(REACTIVE + std::mem::offset_of!(crate::ffx::Resource, state) == 0x100);
};

/// How the title's reactive mask goes into an evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MaskUse {
    /// Not given to NGX, which evaluates without one.
    Left,
    /// Given in the layout it is in.
    AsIs,
    /// Given, moved between these legacy D3D12 states for the evaluation and
    /// back after it.
    Moved { from: u32, to: u32 },
}

/// How the reactive mask `mask`, which the title states in
/// `FfxApiResourceState` `stated`, goes into an evaluation that also reads
/// `inputs` and writes `output`. Asked with what became of its copy
/// ([`place`]), so no move is decided before the copy stands.
///
/// Left out: none named, one with no host texture (`has_host`), one whose
/// copy failed (its old contents would mark the wrong pixels), and the output
/// itself, which is not read while it is written. Moved: only a texture the
/// title's barriers drive and no other place names, stated in no read of
/// compute shaders; another place's texture stays as that place needs it.
fn mask_use(mask: This, stated: u32, placed: Placed, has_host: bool, inputs: &[This], output: This) -> MaskUse {
    if mask.is_null() || !has_host || placed == Placed::Stale || mask == output {
        return MaskUse::Left;
    }
    if placed == Placed::Current || stated & crate::ffx::STATE_COMPUTE_READ != 0 || inputs.contains(&mask) {
        return MaskUse::AsIs;
    }
    MaskUse::Moved {
        from: crate::ffx::legacy_state(stated),
        to: crate::ffx::legacy_state(crate::ffx::STATE_COMPUTE_READ),
    }
}

/// Records a cross-queue layout bracket on `list` when DLSS temporarily moves
/// a read-only reactive mask around evaluation (`MaskUse::Moved`), so a
/// concurrent read on another host queue does not overlap with the transition.
fn note_moved_mask(
    list: &crate::host::HostList,
    mask: MaskUse,
    copy: Option<&std::sync::Arc<crate::resource::HostTexture>>,
) {
    if matches!(mask, MaskUse::Moved { .. })
        && let Some(copy) = copy
    {
        list.note_bracket(copy);
    }
}

/// Runs `evaluate` with the reactive mask moved as `mask` says: `barrier` is
/// called with the states before and after right ahead of it, and the other
/// way round right behind it, so the title's own barriers find the mask where
/// the title left it.
fn with_mask_moved<R>(mask: MaskUse, barrier: impl Fn(u32, u32), evaluate: impl FnOnce() -> R) -> R {
    if let MaskUse::Moved { from, to } = mask {
        barrier(from, to);
    }
    let result = evaluate();
    if let MaskUse::Moved { from, to } = mask {
        barrier(to, from);
    }
    result
}

/// The feature in `slot`, one of the context's, for a dispatch that asks
/// `asked`, made on `list` if it has none that fits (none where NGX refuses
/// it), and whether NGX was asked to make it. The list holds the feature from
/// here, whatever comes of the dispatch: what its making and its evaluation
/// record needs it until the list has run. The title's state stands on the
/// list again behind a making.
fn ensure_feature(
    ngx: &Ngx,
    ctx: &Context,
    slot: &Mutex<Slot<Feature>>,
    list: &crate::host::HostList,
    state: &mut crate::draw::State,
    asked: Shape,
) -> (Option<Arc<Feature>>, bool) {
    let (feature, made_here) = find_or_make(slot, &LOCK, asked, Some(ctx.retry_counts(asked.kind)), |shape| {
        // Under NGX's lock: not behind an evaluation that lost it, for which
        // this list may have waited here (`NGX_LOST`).
        if ngx_lost() {
            return None;
        }
        crate::cardzones::own(list, CARD_UPSCALING);
        make_feature(ngx, ctx, list.list.as_raw(), shape)
    });
    if let Some(feature) = &feature {
        list.hold(Box::new(feature.clone()));
    }
    if made_here {
        // Made or not, NGX may have set heaps, a root signature or a
        // pipeline of its own.
        state.after_foreign(list);
    }
    (feature, made_here)
}

/// A dispatch's inputs as either feature takes them: the host copies and the
/// values of the title's description, its scalars sanitized.
#[derive(Clone, Copy)]
struct Inputs {
    color: *mut c_void,
    depth: *mut c_void,
    vectors: *mut c_void,
    exposure: Option<*mut c_void>,
    out: *mut c_void,
    jitter: [f32; 2],
    scale: [f32; 2],
    render: [u32; 2],
    pre_exposure: f32,
    frame_ms: f32,
    camera: Option<Lens>,
}

/// The camera's plane distances and vertical field of view (radians), named
/// as OptiScaler takes them from FidelityFX titles. It answers for NGX on
/// AMD and Intel cards and makes frame generation's projection of them;
/// without them it takes 60 degrees and planes of its own, and a generated
/// frame then places the background beside a moving outline by the wrong
/// lens. NVIDIA's NGX has no parameters of these names.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Lens {
    near: f32,
    far: f32,
    fov: f32,
}

impl Lens {
    /// Of a dispatch's two planes and field of view. The larger plane comes
    /// first where the depth is inverted, as the title and OptiScaler have
    /// it; an infinite one is a finite stand-in, as the feature is not made
    /// for an infinite far plane. `None` for values that are no camera's.
    fn of_dispatch(planes: [f32; 2], fov: f32, depth_inverted: bool) -> Option<Self> {
        let (planes, odd_planes) = crate::ffx::sanitize_camera_planes(planes, crate::ffx::FarPlane::Finite);
        let (fov, odd_fov) = crate::ffx::sanitize_fov(fov);
        if odd_planes || odd_fov || fov >= std::f32::consts::PI {
            return None;
        }
        let (least, most) = (planes[0].min(planes[1]), planes[0].max(planes[1]));
        let (near, far) = if depth_inverted { (most, least) } else { (least, most) };
        Some(Self { near, far, fov })
    }
}

/// Whether the upscaler is given the title's camera ([`Lens`]):
/// on unless `LARP_UPSCALER_CAMERA` says off. Read once on first use;
/// runtime only (`crate::pipeline::manifest`).
fn camera_given() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::switch::asked("LARP_UPSCALER_CAMERA").unwrap_or(true);
        if !on {
            tracing::info!("DLSS: the title's camera planes and field of view are not given to the upscaler (LARP_UPSCALER_CAMERA)");
        }
        on
    })
}

/// Consecutive dispatches can straddle a pause even when the title reports
/// a normal frame time. Measure the gap on the host before reusing history.
const MAX_HISTORY_GAP_US: u64 = 1_000_000;

/// Evaluates `feature`, one of `kind`, into `list` for `dispatch` under NGX's
/// lock, with the parameters both kinds take and then `extra`'s, which runs
/// under the same lock right before the evaluation. The result, and whether
/// the history was reset (`asked_reset`, a missed dispatch or a long gap).
/// None: NGX is lost and nothing was called. Where this evaluation loses it
/// ([`loses_ngx`]), it is lost before the lock is let go.
fn evaluate(
    ngx: &Ngx,
    kind: FeatureKind,
    feature: &Feature,
    list: *mut c_void,
    dispatch: u64,
    asked_reset: bool,
    inputs: &Inputs,
    extra: impl FnOnce(&Map),
) -> Option<(u32, bool)> {
    let map = Map { params: feature.params as *mut Params, layout: ngx.layout };
    #[cfg(feature = "diagnostics")]
    PRE_EXPOSURES.lock().unwrap_or_else(|e| e.into_inner()).dlss_got(inputs.pre_exposure);
    let held = lock()?;
    if feature.history.skipped(dispatch) && !asked_reset {
        // Said for the first few: a release build counts resets nowhere else.
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Relaxed) < 3 {
            tracing::info!(
                dispatch,
                "DLSS: history restarted, the upscaler did not get the dispatch before this one (said 3 times at most)"
            );
        }
    }
    let now_us = crate::host::now_us();
    #[cfg(test)]
    let now_us = ngx.evaluation_us.unwrap_or(now_us);
    let reset = feature.history.needs_reset(dispatch, asked_reset)
        || now_us.saturating_sub(feature.last_evaluation_us.load(Relaxed)) > MAX_HISTORY_GAP_US;
    let Inputs { color, depth, vectors, exposure, out, jitter, scale, render, pre_exposure, frame_ms, camera } = *inputs;
    map.set_resource(c"Color", color);
    map.set_resource(c"Output", out);
    map.set_resource(c"Depth", depth);
    map.set_resource(c"MotionVectors", vectors);
    map.set_resource(c"ExposureTexture", exposure.unwrap_or(std::ptr::null_mut()));
    map.set_f32(c"Jitter.Offset.X", jitter[0]);
    map.set_f32(c"Jitter.Offset.Y", jitter[1]);
    map.set_f32(c"MV.Scale.X", scale[0]);
    map.set_f32(c"MV.Scale.Y", scale[1]);
    map.set_i32(c"Reset", i32::from(reset));
    map.set_f32(c"Sharpness", 0.0);
    map.set_u32(c"DLSS.Render.Subrect.Dimensions.Width", render[0]);
    map.set_u32(c"DLSS.Render.Subrect.Dimensions.Height", render[1]);
    map.set_f32(c"DLSS.Pre.Exposure", pre_exposure);
    map.set_f32(c"DLSS.Exposure.Scale", 1.0);
    map.set_f32(c"FrameTimeDeltaInMsec", frame_ms);
    // The map is kept from frame to frame. A frame without a sound camera
    // leaves the last sound one in it: a lens rarely changes in one frame.
    if let Some(Lens { near, far, fov }) = camera {
        map.set_f32(c"FSR.cameraNear", near);
        map.set_f32(c"FSR.cameraFar", far);
        map.set_f32(c"FSR.cameraFovAngleVertical", fov);
    }
    extra(&map);
    // SAFETY: an open host list, a live feature and its map; what `extra` set
    // points at what its caller keeps alive past this call.
    let result = unsafe { (ngx.evaluate)(list, feature.handle as *const c_void, map.params, std::ptr::null()) };
    if loses_ngx(kind, result) {
        held.lose_ngx();
    }
    feature.last_evaluation_us.store(now_us, Relaxed);
    feature.history.evaluated(dispatch, succeeded(result));
    Some((result, reset))
}

/// What the card's time in the feature's making and evaluation goes under
/// (`crate::cardzones`).
pub(crate) const CARD_UPSCALING: &str = "layer: DLSS upscaling";

/// One dispatch, as both features' paths take it.
struct Pass<'a> {
    ngx: &'a Ngx,
    ctx: &'a Context,
    list: &'a crate::host::HostList,
    /// Its number on the context.
    dispatch: u64,
    /// The title asked for a reset (a camera cut).
    title_reset: bool,
    inputs: Inputs,
    upscale: [u32; 2],
    /// The feature finds the exposure: the context's flag, or no exposure
    /// texture.
    auto_exposure: bool,
}

impl Pass<'_> {
    /// What the dispatch asks of a feature of `kind`: one made for the render
    /// size and mode at hand, not the context's most render size, which is
    /// the output size on this title and would make every mode a DLAA
    /// feature.
    fn asked(&self, kind: FeatureKind) -> Shape {
        let render = self.inputs.render;
        Shape {
            kind,
            render,
            output: self.upscale,
            quality: perf_quality(render[0] as f32 / self.upscale[0].max(1) as f32),
            auto_exposure: self.auto_exposure,
        }
    }
}

/// What a feature's path did with a dispatch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Upscaled {
    /// The output is written, with the history reset or not; `None`: it is
    /// not.
    reset: Option<bool>,
    /// NGX or a pass of the layer's recorded into the list.
    recorded: bool,
}

/// What ray reconstruction alone takes of a dispatch.
struct RrInputs {
    scene: usize,
    /// The title's type of the list the dispatch is in (`crate::list::kind_of`).
    list_kind: Option<u32>,
    // G-buffer draws publish the command list's frame; the water capture guard
    // owns the present-frame token from dispatch entry, even on an early return.
    frame: u64,
    water_frame: Option<u64>,
    /// The card's free bytes, if known (`crate::cardmem::headroom`).
    headroom: Option<u64>,
    /// The camera's two planes, field of view and depth direction.
    planes: [f32; 2],
    fov: f32,
    depth_inverted: bool,
}

/// Where a frame's guides come from, as far as known before NGX is asked.
enum GuidesFrom {
    /// Its own G-buffer: converted once the feature is there.
    Own(crate::rr::Sources),
    /// Its own G-buffer, which a list not submitted yet draws: converted at
    /// the submission (`crate::rr::late`).
    Late(crate::rr::Late),
    /// Those of a frame next to it, its own not readable for this reason
    /// (`crate::rr::earlier_guides`).
    Earlier(crate::rr::Guides, crate::rr::Fallback),
}

/// Upscales `pass` with ray reconstruction, fed the guides of the title's
/// G-buffer and the dispatch's camera. A frame whose G-buffer was drawn but
/// cannot be read is fed those of a frame next to it where there are any,
/// so that neither feature starts its history again for it. A frame that
/// goes without it is counted (`crate::rr::fell_back`) and left to
/// [`super_resolve`]. A frame recorded ahead of the list that draws its
/// G-buffer leaves its guides to its submission (`crate::rr::late`).
///
/// In this order: whether the frame can be given guides, its own or those of
/// a frame next to it, before NGX is asked for anything (a menu without a
/// G-buffer makes no feature); the feature, which the list holds from its
/// making on; the guides; the evaluation. A feature NGX refused is known
/// first of all, so it keeps no guides. The title's reactive `mask` is given
/// only where asked for ([`MaskFor`]).
fn ray_reconstruct(pass: &Pass, state: &mut crate::draw::State, rr: &RrInputs, mask: &Mask) -> Upscaled {
    let Pass { ngx, ctx, list, ref inputs, .. } = *pass;
    let without = |why, recorded| {
        crate::rr::fell_back(why);
        Upscaled { reset: None, recorded }
    };
    let asked = pass.asked(FeatureKind::RayReconstruction);
    if waiting(ctx, asked) {
        return without(crate::rr::Fallback::Refused, false);
    }
    // Where the frame's G-buffer cannot be read, the guides of a frame next
    // to it, if there are any (`crate::rr::earlier_guides`): asked for here
    // too, before NGX is.
    let earlier = |why| crate::rr::earlier_guides(list, rr.list_kind, why, inputs.render, rr.frame, pass.title_reset);
    let found = match crate::rr::preflight(list, rr.list_kind, inputs.render, rr.frame, rr.headroom) {
        Ok(sources) => GuidesFrom::Own(sources),
        Err(why) => match earlier(why) {
            Ok(guides) => GuidesFrom::Earlier(guides, why),
            Err(why) => {
                let (kind, cut) = (rr.list_kind, pass.title_reset);
                match crate::rr::late(list, kind, why, inputs.render, rr.frame, cut, rr.headroom) {
                    Ok(late) => GuidesFrom::Late(late),
                    Err(why) => return without(why, false),
                }
            }
        },
    };
    hold_ray_reconstruction(ctx, &RR_HOLDERS);
    let (feature, made_here) = ensure_feature(ngx, ctx, &ctx.rr, list, state, asked);
    let Some(feature) = feature else {
        crate::rr::release_targets();
        return without(crate::rr::Fallback::Refused, made_here);
    };
    // The title's own planes and field of view: they only pick out the camera
    // record the matrices are made from, so a value not usable matches no
    // record rather than a sanitized stand-in matching one.
    let view = crate::dlssfg::dispatch_view(rr.planes, rr.fov, rr.depth_inverted);
    // Only the identity goes to submission. A COM address can be reused
    // after the list that captured a reflection lets go of its depth.
    static CHECK_DEPTH: OnceLock<bool> = OnceLock::new();
    let check = CHECK_DEPTH.get_or_init(|| larp_core::switch::asked("LARP_RR_HIT_DEPTH") != Some(false));
    let depth = check.then(|| {
        // Host texture IDs start at one. Zero matches no known copy.
        crate::resource::host_copy_made(rr.scene as _)
            .filter(|host| host.texture.as_raw() == inputs.depth)
            .map_or(0, |host| host.id())
    });
    let guides = match found {
        GuidesFrom::Own(sources) => {
            match crate::rr::gather(list, state, &sources, view, depth, pass.title_reset, &feature.rr_history) {
                Ok(guides) => guides,
                Err(why) => match earlier(why) {
                    Ok(guides) => {
                        crate::rr::stood_in(why);
                        guides
                    }
                    Err(why) => return without(why, made_here),
                },
            }
        }
        // Counted only here: a feature NGX refused leaves the frame without them.
        GuidesFrom::Earlier(guides, why) => {
            crate::rr::stood_in(why);
            guides
        }
        GuidesFrom::Late(late) => match crate::rr::gather_late(list, &late, view, depth, &feature.rr_history) {
            Ok(guides) => guides,
            Err(why) => return without(why, made_here),
        },
    };
    let water = rr.water_frame.map(|frame| {
        rr.depth_inverted && !pass.title_reset && crate::rr::water::apply(
            list, state, &guides, view.as_ref(), rr.scene, inputs.depth, inputs.render, frame,
        ).is_some()
    });
    let outcome = evaluate_guided(pass, state, &feature, &guides, view, mask);
    if water.is_some() {
        let prelude = list.rr.prelude();
        crate::rr::water::evaluated(water, outcome.reset.is_some(), prelude.as_ref().map(|p| &p.pending_water));
    }
    outcome
}

/// Computes the `Reset` flag for one RR evaluation of `feature`, consuming
/// any pending history invalidation recorded for that feature's skipped
/// preludes without affecting any other context's RR feature.
///
/// Always queries `token.take_dirty()` even when `title_reset` is already
/// true so a camera cut satisfies the pending reset as well.
///
/// `own_prelude`: the evaluation's own conversion waits for its submission,
/// knowing this of its G-buffer. One of another evaluation that waits and
/// knows no pass resets this one too, as it may well skip
/// (`crate::rr::HistoryToken::evaluates`).
fn guided_reset(token: &crate::rr::HistoryToken, own_prelude: Option<crate::rr::Waits>, title_reset: bool) -> bool {
    token.evaluates(own_prelude, title_reset)
}

/// Evaluates ray reconstruction's `feature` for `pass` with the frame's
/// `guides`, the dispatch's camera where it is known (`view`) and the
/// title's reactive `mask`.
fn evaluate_guided(
    pass: &Pass,
    state: &mut crate::draw::State,
    feature: &Feature,
    guides: &crate::rr::Guides,
    view: Option<crate::dlssfg::DispatchView>,
    mask: &Mask,
) -> Upscaled {
    let Pass { ngx, ctx, list, dispatch, title_reset, ref inputs, .. } = *pass;
    // Read by NGX at the evaluation: alive on this stack until it returns.
    let matrices = view.map(|v| (v.world_to_view, v.view_to_clip));
    crate::cardzones::own(list, CARD_UPSCALING);
    let own_prelude = guides.own.then(|| list.rr.prelude()).flatten().map(|prelude| prelude.waits());
    let reset = guided_reset(&feature.rr_history, own_prelude, title_reset);
    let evaluated = mask.around(list, |mask_given| {
        let kind = FeatureKind::RayReconstruction;
        evaluate(ngx, kind, feature, list.list.as_raw(), dispatch, reset, inputs, |map| {
            let guide = |r: &ID3D12Resource| r.as_raw();
            let hit_distance = if matrices.is_some() {
                guides
                    .specular_hit_distance
                    .as_ref()
                    .map_or(std::ptr::null_mut(), guide)
            } else {
                std::ptr::null_mut()
            };
            rr_parameters(
                map,
                [guide(&guides.diffuse_albedo), guide(&guides.specular_albedo), guide(&guides.normals_roughness)],
                hit_distance,
                matrices.as_ref(),
                mask_given,
            );
        })
    });
    // NGX left the list in a state of its own.
    state.after_foreign(list);
    let Some((result, reset)) = evaluated else {
        // NGX was lost under another evaluation; that one said so.
        leave_ray_reconstruction(ctx, &RR_HOLDERS);
        return Upscaled { reset: None, recorded: true };
    };
    if succeeded(result) {
        return Upscaled { reset: Some(reset), recorded: true };
    }
    once_rr_failed("evaluating", result);
    if loses_ngx(FeatureKind::RayReconstruction, result) {
        ngx_was_lost(result);
    }
    if crate::rr::evaluation_failed() || ngx_lost() {
        leave_ray_reconstruction(ctx, &RR_HOLDERS);
    }
    Upscaled { reset: None, recorded: true }
}

/// A camera's world to view and view to clip matrices, row by row.
type Matrices = ([[f32; 4]; 4], [[f32; 4]; 4]);

/// Sets the parameters ray reconstruction takes: its guides (diffuse albedo,
/// specular albedo, normals with the roughness in `.w`), optional specular hit
/// distance, the camera's `matrices`, which must live until the evaluation,
/// and the title's reactive mask ([`set_mask`]). Every input not given is set
/// to null: the map is kept from frame to frame.
fn rr_parameters(
    map: &Map,
    guides: [*mut c_void; 3],
    hit_distance: *mut c_void,
    matrices: Option<&Matrices>,
    mask: *mut c_void,
) {
    let null = std::ptr::null_mut();
    let [diffuse_albedo, specular_albedo, normals_roughness] = guides;
    map.set_resource(c"DLSS.Input.DiffuseAlbedo", diffuse_albedo);
    map.set_resource(c"DLSS.Input.SpecularAlbedo", specular_albedo);
    map.set_resource(c"GBuffer.Normals", normals_roughness);
    // (In the normals' `.w`: `DLSS.Roughness.Mode`.)
    map.set_resource(c"GBuffer.Roughness", null);
    map.set_resource(c"GBuffer.SpecularMvec", null);
    let hit_distance = if matrices.is_some() { hit_distance } else { null };
    map.set_resource(c"DLSSD.SpecularHitDistance", hit_distance);
    set_mask(map, mask);
    let (world_to_view, view_to_clip): (*const c_void, *const c_void) = match matrices {
        Some((world_to_view, view_to_clip)) => (world_to_view.as_ptr().cast(), view_to_clip.as_ptr().cast()),
        None => (std::ptr::null(), std::ptr::null()),
    };
    map.set_pointer(c"WorldToViewMatrix", world_to_view);
    map.set_pointer(c"ViewToClipMatrix", view_to_clip);
}

/// The reactive mask the title names in a dispatch, the state it says the
/// mask is in, and the resources the mask may be one of.
struct Reactive {
    mask: This,
    stated: u32,
    title_inputs: [This; 4],
    title_out: This,
    /// The size the frame was rendered at, which the mask covers.
    render: [u32; 2],
}

/// Whether a host texture of this description can be the mask of a frame
/// rendered at `render`: one flat picture with nothing beside it (no array, no
/// smaller levels, no samples), one channel of a number from 0 to 1, over the
/// whole of the frame. For FSR's masks too ([`crate::fsr`]).
pub(crate) fn fits_as_mask(d: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC, render: [u32; 2]) -> bool {
    use windows::Win32::Graphics::{Direct3D12::D3D12_RESOURCE_DIMENSION_TEXTURE2D, Dxgi::Common::*};
    d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && d.SampleDesc.Count == 1
        && d.DepthOrArraySize == 1
        && d.MipLevels == 1
        && d.Width >= u64::from(render[0])
        && d.Height >= render[1]
        && matches!(d.Format, DXGI_FORMAT_R8_UNORM | DXGI_FORMAT_R8_TYPELESS | DXGI_FORMAT_R16_UNORM | DXGI_FORMAT_R16_FLOAT)
}

/// Which of DLSS's two features are given the title's reactive mask
/// (`LARP_DLSS_BIAS_MASK`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MaskFor {
    super_resolution: bool,
    ray_reconstruction: bool,
}

impl MaskFor {
    const NEITHER: Self = Self { super_resolution: false, ray_reconstruction: false };

    /// What the switch says with super resolution at the preset the player
    /// names, if any: neither feature for an off word, both for an on word.
    /// Else super resolution at preset F alone, the one preset that reads the
    /// mask: NVIDIA's guide (3.15) has it not used with the later ones, which
    /// are the default at every mode.
    fn of(switch: Option<bool>, preset: Option<u32>) -> Self {
        Self {
            super_resolution: switch.unwrap_or(preset == Some(PRESET_F)),
            ray_reconstruction: switch.unwrap_or(false),
        }
    }

    /// The switch is read once on first use; runtime only
    /// (`crate::pipeline::manifest`).
    fn now(preset: Option<u32>) -> Self {
        static SWITCH: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
        Self::of(*SWITCH.get_or_init(|| larp_core::switch::asked("LARP_DLSS_BIAS_MASK")), preset)
    }

    fn any(self) -> bool {
        self.super_resolution || self.ray_reconstruction
    }
}

/// The title's own switch of its reactive and transparency masks, a byte of
/// its FidelityFX object (`larp_game::hooks::UpscalerMasks`): with 1 there it
/// fills both masks each frame and gives them with the dispatch.
///
/// Why no write of ours meets one of the title's, or a read of it:
/// - The constructor is that one object's: it takes no object, and names the
///   byte and the object's table of functions by their place in the image.
///   The byte is known to us ([`TitleMasks::seen`]) only from a call the
///   title makes through that table, so the constructor is over. Were it run
///   again it would clear the byte, and the next dispatch would set it again:
///   the switch is off for a frame, and nothing else hangs on it.
/// - The title compares the byte twice a frame, in the function that then
///   makes the dispatch, and we write it inside that dispatch
///   ([`TitleMasks::ask`]): on the same thread, after both compares. So a
///   frame has the masks both filled and given or neither, and a change of
///   upscaler is followed at the next frame. The next frame's compares follow
///   this dispatch as the title's own next use of the object does.
/// - The third compare, before the making of the textures, decides nothing
///   any more: they are always made, so there is no value of the byte with
///   which a mask is filled or given that was not made.
pub struct TitleMasks {
    /// The object the table names and the byte's place in it; 0 with the
    /// title's code as it was.
    object: AtomicUsize,
    asked: AtomicUsize,
    /// The byte's address, once the title has shown its object is that one.
    byte: AtomicUsize,
}

static TITLE_MASKS: TitleMasks = TitleMasks::new();

pub fn title_masks() -> &'static TitleMasks {
    &TITLE_MASKS
}

impl TitleMasks {
    const fn new() -> Self {
        Self { object: AtomicUsize::new(0), asked: AtomicUsize::new(0), byte: AtomicUsize::new(0) }
    }

    /// The title's code always makes the masks' textures now; its object is to
    /// be at `object`, the byte `asked` in.
    pub fn placed(&self, object: usize, asked: usize) {
        self.asked.store(asked, Relaxed);
        self.object.store(object, Relaxed);
    }

    /// The title called a function of its FidelityFX object `object`: the
    /// byte is written only in the one the table names.
    pub fn seen(&self, object: usize) {
        let expected = self.object.load(Relaxed);
        if expected == 0 || self.byte.load(Relaxed) != 0 {
            return;
        }
        if object == expected {
            self.byte.store(object + self.asked.load(Relaxed), Relaxed);
        } else {
            self.object.store(0, Relaxed);
            tracing::warn!("upscaler: without the title's masks: its FidelityFX object is not where the table names it");
        }
    }

    /// Asks for the masks from the next frame on, or for none.
    fn ask(&self, read: bool) {
        let at = self.byte.load(Relaxed);
        if at == 0 {
            return;
        }
        // SAFETY: a byte of the title's own object, a global of its image; only
        // this and its constructor write it, never at once ([`TitleMasks`]).
        let byte = unsafe { AtomicU8::from_ptr(at as *mut u8) };
        if byte.load(Relaxed) != u8::from(read) {
            byte.store(u8::from(read), Relaxed);
            tracing::info!(
                "upscaler: the title {} its reactive and transparency masks from stencil and G-buffer data (LARP_UPSCALER_MASKS)",
                if read { "makes" } else { "no longer makes" }
            );
        }
    }
}

/// The NGX parameter both features read the reactive mask from.
const BIAS_MASK: &std::ffi::CStr = c"DLSS.Input.Bias.Current.Color.Mask";

/// The reactive mask's copy, host texture and use, where `wanted`
/// ([`MaskFor`]): `prepare` places the copy and finds the host texture,
/// `decide` is [`mask_use`] for them. Off, neither runs: nothing is placed,
/// looked up or moved, and the mask is [`MaskUse::Left`].
fn prepare_mask(
    wanted: bool,
    prepare: impl FnOnce() -> (Placed, Option<*mut c_void>),
    decide: impl FnOnce(Placed, bool) -> MaskUse,
) -> (Placed, Option<*mut c_void>, MaskUse) {
    if !wanted {
        return (Placed::No, None, MaskUse::Left);
    }
    let (placed, host_mask) = prepare();
    (placed, host_mask, decide(placed, host_mask.is_some()))
}

/// Sets [`BIAS_MASK`] through `set`: the host texture where the mask is given,
/// null otherwise. Written on every evaluation, so the parameter map (kept
/// from frame to frame) never holds an earlier frame's mask.
fn bind_mask(mask: MaskUse, host_mask: Option<*mut c_void>, mut set: impl FnMut(&std::ffi::CStr, *mut c_void)) {
    let given = if mask == MaskUse::Left { std::ptr::null_mut() } else { host_mask.unwrap_or(std::ptr::null_mut()) };
    set(BIAS_MASK, given);
}

/// The title's reactive mask as an evaluation of either feature takes it:
/// worked out once a dispatch ([`Mask::of`]), after its inputs and before
/// anything of the evaluation's is recorded.
struct Mask {
    resource: This,
    placed: Placed,
    /// Its host texture.
    host: Option<*mut c_void>,
    usage: MaskUse,
}

impl Mask {
    /// No mask given.
    const NONE: Mask = Mask { resource: std::ptr::null(), placed: Placed::No, host: None, usage: MaskUse::Left };

    /// The mask the title names in a dispatch, where `wanted` ([`MaskFor`]): its
    /// copy is brought up to date if it is a placed view ([`place`]), the last
    /// of the copies into placed views, so all of them stand before it is
    /// moved, which is around the evaluation alone. One the title named that
    /// cannot be read is counted and said once. Off, nothing is placed,
    /// looked up or moved ([`prepare_mask`]).
    fn of(list: &crate::host::HostList, wanted: bool, reactive: &Reactive) -> Mask {
        let &Reactive { mask: resource, stated, ref title_inputs, title_out, render } = reactive;
        let (placed, host, usage) = prepare_mask(
            wanted,
            || {
                let placed = place(list, resource);
                // SAFETY: a description by value.
                let fits = |host: &&ID3D12Resource| fits_as_mask(&unsafe { host.GetDesc() }, render);
                (placed, crate::resource::host_resource(resource).filter(fits).map(ID3D12Resource::as_raw))
            },
            |placed, has_host| mask_use(resource, stated, placed, has_host, title_inputs, title_out),
        );
        if wanted && usage == MaskUse::Left && !resource.is_null() {
            #[cfg(feature = "diagnostics")]
            MISSING_REACTIVE.fetch_add(1, Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::warn!(
                    host_copy_that_fits = host.is_some(),
                    out_of_date = placed == Placed::Stale,
                    is_the_output = resource == title_out,
                    "DLSS: the reactive mask the title named cannot be read and is left out (said once)"
                );
            }
        }
        Mask { resource, placed, host, usage }
    }

    /// Runs an evaluation on `list` (`evaluate`, given the mask for NGX: null
    /// where none is given) with the mask moved around it as
    /// [`with_mask_moved`] says, so the title's own barriers find it where the
    /// title left it.
    fn around<R>(&self, list: &crate::host::HostList, evaluate: impl FnOnce(*mut c_void) -> R) -> R {
        if matches!(self.usage, MaskUse::Moved { .. }) {
            note_moved_mask(list, self.usage, crate::resource::host_copy(self.resource).as_ref());
        }
        let move_mask = |from, to| crate::barriers::title_transition(list, self.resource as usize, u32::MAX, from, to);
        with_mask_moved(self.usage, move_mask, || {
            if self.usage != MaskUse::Left {
                read_by_shaders(list, self.resource, self.placed);
            }
            let mut given = std::ptr::null_mut();
            bind_mask(self.usage, self.host, |_, mask| given = mask);
            evaluate(given)
        })
    }
}

/// Sets the reactive mask an evaluation is given, `mask`, read from its top
/// left: null where none is given, so the map (kept from frame to frame)
/// never holds an earlier frame's mask.
fn set_mask(map: &Map, mask: *mut c_void) {
    map.set_resource(BIAS_MASK, mask);
    map.set_u32(c"DLSS.Input.Bias.Current.Color.Subrect.Base.X", 0);
    map.set_u32(c"DLSS.Input.Bias.Current.Color.Subrect.Base.Y", 0);
}

/// Upscales `pass` with super resolution, given the title's reactive `mask`.
fn super_resolve(pass: &Pass, state: &mut crate::draw::State, mask: &Mask) -> Upscaled {
    let Pass { ngx, ctx, list, dispatch, title_reset, ref inputs, .. } = *pass;
    let asked = pass.asked(FeatureKind::SuperResolution);
    if waiting(ctx, asked) {
        return Upscaled::default();
    }
    let (feature, made_here) = ensure_feature(ngx, ctx, &ctx.sr, list, state, asked);
    let Some(feature) = feature else {
        return Upscaled { reset: None, recorded: made_here };
    };
    if made_here && ctx.sr_released_for_rr.swap(false, Relaxed) {
        ctx.sr_remade.fetch_add(1, Relaxed);
    }
    crate::cardzones::own(list, CARD_UPSCALING);
    let evaluated = mask.around(list, |mask_given| {
        let (kind, list) = (FeatureKind::SuperResolution, list.list.as_raw());
        evaluate(ngx, kind, &feature, list, dispatch, title_reset, inputs, |map| set_mask(map, mask_given))
    });
    // NGX left the list in a state of its own.
    state.after_foreign(list);
    let Some((result, reset)) = evaluated else {
        // NGX was lost under ray reconstruction's evaluation of another
        // context while this one waited: said there.
        return Upscaled { reset: None, recorded: true };
    };
    if succeeded(result) {
        return Upscaled { reset: Some(reset), recorded: true };
    }
    once_failed("evaluating", result);
    Upscaled { reset: None, recorded: true }
}

/// Writes the picture of `pass`, which no feature has written, by plain
/// enlargement ([`crate::plainscale`]): the title shows its output whatever
/// became of the dispatch. Whether it was recorded; the title's state stands
/// on the list again behind it.
fn enlarge(pass: &Pass, state: &mut crate::draw::State) -> bool {
    let Pass { ngx, list, ref inputs, upscale, .. } = *pass;
    // The title's own jitter, whatever sign NGX is given.
    let jitter = if ngx.negate_jitter { inputs.jitter.map(|j| -j) } else { inputs.jitter };
    if !crate::plainscale::record(list, inputs.color, inputs.out, inputs.render, upscale, jitter) {
        return false;
    }
    state.after_foreign(list);
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::warn!(
            render = format_args!("{}x{}", inputs.render[0], inputs.render[1]),
            output = format_args!("{}x{}", upscale[0], upscale[1]),
            "DLSS: no feature wrote a frame; such frames are the rendered picture enlarged, and DLSS is asked for \
             again after a while (said once)"
        );
    }
    true
}

/// Whether the stabiliser runs behind an evaluation: behind super
/// resolution's picture, told by this dispatch alone (`by_rr`: ray
/// reconstruction upscaled it). Not by [`crate::rr::running`], which stays
/// true through up to seven frames in a row without it: a lone super
/// resolution frame between frames of ray reconstruction's is stabilised as
/// any other.
fn stabilises(by_rr: bool) -> bool {
    !by_rr
}

/// A dispatch was upscaled with ray reconstruction: every
/// [`SR_RELEASE_AFTER`] of them in a row, super resolution's feature is let
/// go where [`should_release_sr`] says so. Ask about recent refusals under
/// the slot lock. Another list may have fallen back and made the feature
/// again while this one waited for it.
fn after_ray_reconstruction(ctx: &Context, headroom: Option<u64>, guides_refused: impl FnOnce() -> bool) {
    let streak = ctx.rr_streak.fetch_add(1, Relaxed).saturating_add(1);
    if !streak.is_multiple_of(SR_RELEASE_AFTER) {
        return;
    }
    let old = {
        let mut slot = ctx.sr.lock().unwrap_or_else(|e| e.into_inner());
        if ctx.rr_streak.load(Relaxed) != streak
            || !should_release_sr(headroom, streak, ctx.sr_remade.load(Relaxed), guides_refused())
        {
            return;
        }
        if !matches!(*slot, Slot::Made(..)) {
            return;
        }
        ctx.sr_released_for_rr.store(true, Relaxed);
        std::mem::replace(&mut *slot, Slot::Empty)
    };
    // Releasing a feature takes NGX's lock.
    drop(old);
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::info!(
            dispatches_in_a_row = streak,
            free_mib = headroom.map(|room| room >> 20),
            "DLSS: super resolution's feature is let go while Ray Reconstruction answers, for the video memory \
             (said once)"
        );
    }
}

/// Whether NGX refused what a dispatch that asks `asked` needs of `slot`.
#[cfg(test)]
fn refused<F>(slot: &Mutex<Slot<F>>, asked: Shape) -> bool {
    matches!(slot.lock().unwrap_or_else(|e| e.into_inner()).find(asked), Found::Refused)
}

/// Dispatches until NGX is asked again for the feature it refused:
/// this many, twice as many at each refusal in a row, at most
/// [`RR_RETRY_DOUBLINGS`] times. A refusal may pass (the card had no memory
/// for the feature), and one that does not costs next to nothing so seldom.
const RR_RETRY_AFTER: u32 = 600;
const RR_RETRY_DOUBLINGS: u32 = 6;

/// Only expire the refusal this dispatch found. Another list can replace
/// it with a live feature or another refusal while we wait for the lock.
fn waiting(ctx: &Context, asked: Shape) -> bool {
    let (refusals, waited) = ctx.retry_counts(asked.kind);
    if refusals.load(Relaxed) == 0 {
        return false;
    }
    let slot = match asked.kind {
        FeatureKind::SuperResolution => &ctx.sr,
        FeatureKind::RayReconstruction => &ctx.rr,
    };
    let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(*slot, Slot::Refused(shape) if shape == feature_shape_for_create(None, asked)) {
        return false;
    }
    let wait = RR_RETRY_AFTER << refusals.load(Relaxed).saturating_sub(1).min(RR_RETRY_DOUBLINGS);
    if waited.fetch_add(1, Relaxed).saturating_add(1) < wait {
        return true;
    }
    waited.store(0, Relaxed);
    *slot = Slot::Empty;
    false
}

/// Clear the wait with the slot. Release the feature outside the lock.
fn emptied(ctx: &Context) -> Slot<Feature> {
    let mut slot = ctx.rr.lock().unwrap_or_else(|e| e.into_inner());
    ctx.rr_refusals.store(0, Relaxed);
    ctx.rr_refused_for.store(0, Relaxed);
    std::mem::replace(&mut *slot, Slot::Empty)
}

/// Ray reconstruction is about to leave something on `ctx`: it counts in
/// `holders` ([`RR_HOLDERS`]) until [`leave_ray_reconstruction`].
fn hold_ray_reconstruction(ctx: &Context, holders: &AtomicUsize) {
    if !ctx.rr_held.swap(true, Relaxed) {
        holders.fetch_add(1, Relaxed);
    }
}

/// Lets go of what ray reconstruction left on `ctx`: its feature, or that NGX
/// refused it, and the dispatches counted in a row. Lists that evaluated the
/// feature keep it until they have run. `None`: it left nothing; else whether
/// `ctx` was the last of the `holders`.
fn leave_ray_reconstruction(ctx: &Context, holders: &AtomicUsize) -> Option<bool> {
    if !ctx.rr_held.swap(false, Relaxed) {
        return None;
    }
    drop(emptied(ctx));
    ctx.rr_streak.store(0, Relaxed);
    Some(holders.fetch_sub(1, Relaxed) == 1)
}

/// The title destroys `ctx`: what ray reconstruction left on it goes, with
/// the last of the `holders` ([`RR_HOLDERS`]) the G-buffer passes and the
/// guides, and with the last of the `contexts` ([`DLSS_CONTEXTS`]) all it
/// keeps of its frames. That is asked of the contexts too: the title's
/// passes are found before a dispatch makes its context a holder, and one
/// that never came that far leaves them behind.
fn retire(ctx: &Context, holders: &AtomicUsize, contexts: &AtomicUsize) {
    let last_holder = leave_ray_reconstruction(ctx, holders) == Some(true);
    if ctx.answer.is_dlss() && contexts.fetch_sub(1, Relaxed) == 1 {
        crate::rr::on_last_context_destroyed();
    } else if last_holder {
        crate::rr::forget();
    }
}

/// What answered a dispatch ([`upscale_pass`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum By {
    RayReconstruction,
    /// Asked in its place, or alone; nobody where it failed too.
    SuperResolution,
    /// Nothing was asked: the device is removed, or ray reconstruction's
    /// evaluation lost NGX at this dispatch ([`ngx_lost`]).
    Nobody,
}

/// Upscales `pass`: ray reconstruction where it runs (`rr`), super resolution
/// where it does not or the frame goes without it, each with the title's
/// reactive `mask` where `bias` has it. What answered.
/// Nothing on a removed device: NGX records through the driver as AMD's
/// upscaler does, which faults there ([`crate::fsrfg::runtime`]) and hides the
/// removal.
fn upscale_pass(
    pass: &Pass,
    state: &mut crate::draw::State,
    rr: Option<&RrInputs>,
    bias: MaskFor,
    mask: &Mask,
) -> (Upscaled, By) {
    if crate::fsrfg::device_removed() {
        SKIPPED.fetch_add(1, Relaxed);
        return (Upscaled::default(), By::Nobody);
    }
    let given = |wanted: bool| if wanted { mask } else { &Mask::NONE };
    let by_rr = rr.map_or(Upscaled::default(), |rr| ray_reconstruct(pass, state, rr, given(bias.ray_reconstruction)));
    if by_rr.reset.is_some() {
        crate::rr::note_used();
        after_ray_reconstruction(pass.ctx, rr.and_then(|rr| rr.headroom), crate::rr::guides_refused_for_memory);
        return (by_rr, By::RayReconstruction);
    }
    if ngx_lost() {
        // Ray reconstruction's evaluation lost NGX just now: super resolution
        // is not asked, and the output keeps what it had.
        return (by_rr, By::Nobody);
    }
    pass.ctx.rr_streak.store(0, Relaxed);
    let mut done = super_resolve(pass, state, given(bias.super_resolution));
    done.recorded |= by_rr.recorded;
    (done, By::SuperResolution)
}

/// `ffxDispatch(context, description)`: on an FSR context the runtime's
/// dispatch ([`crate::fsr::dispatch`]), else DLSS evaluated where the
/// title's list stands.
pub extern "system" fn dispatch(context: *mut *mut c_void, desc: *const u8) -> u32 {
    let _zone = larp_tracy::zone!("upscaler: evaluate");
    let water = (crate::rr::active() && crate::rr::water::enabled())
        .then(|| crate::rr::water::Evaluation(crate::frame::current()));
    if context.is_null() || desc.is_null() {
        return FFX_PARAMETER;
    }
    if header_type(desc) != DISPATCH_UPSCALE {
        once_unknown("dispatch", header_type(desc));
        return FFX_UNKNOWN_DESCTYPE;
    }
    // SAFETY: the title's slot, holding what `create_context` wrote.
    let ctx = unsafe { context.read() };
    if ctx.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: made by `create_context`, alive until the title destroys it.
    let ctx = unsafe { &*ctx.cast::<Context>() };
    let title_list = read::<usize>(desc, 0x10) as This;
    // `FfxApiResource`: the resource first, 0x30 bytes each.
    let resource = |offset: usize| read::<usize>(desc, offset) as This;
    let (color, depth, vectors, exposure, reactive, out) =
        (resource(0x18), resource(0x48), resource(0x78), resource(0xA8), resource(REACTIVE), resource(0x138));
    let reactive_state: u32 = read(desc, REACTIVE + std::mem::offset_of!(crate::ffx::Resource, state));
    // What the title names their texels.
    let named = |resource: usize| {
        read::<u32>(
            desc,
            resource
                + std::mem::offset_of!(crate::ffx::Resource, description)
                + std::mem::offset_of!(crate::ffx::ResourceDescription, format),
        )
    };
    let title_jitter: [f32; 2] = [read(desc, 0x168), read(desc, 0x16C)];
    // Sanitized before it is negated: a jitter not finite is 0, never NaN.
    let (mut jitter, odd_jitter) = crate::ffx::sanitize_jitter(title_jitter);
    if ctx.answer.is_dlss() && NGX.get().is_some_and(|ngx| ngx.negate_jitter) {
        jitter = [-jitter[0], -jitter[1]];
    }
    let title_scale: [f32; 2] = [read(desc, 0x170), read(desc, 0x174)];
    let render: [u32; 2] = [read(desc, 0x178), read(desc, 0x17C)];
    let upscale: [u32; 2] = [read(desc, 0x180), read(desc, 0x184)];
    let title_frame_ms: f32 = read(desc, 0x190);
    let title_pre_exposure: f32 = read(desc, 0x194);
    let reset = read::<u8>(desc, 0x198) != 0;
    let dispatch_flags: u32 = read(desc, 0x1AC);
    if dispatch_flags != 0 && ctx.answer.is_dlss() {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(flags = format_args!("{dispatch_flags:#x}"), "DLSS: a dispatch has FidelityFX flags DLSS has no input for (said once)");
        }
    }
    for (i, v) in render.iter().chain(&upscale).enumerate() {
        SIZES[i].store(*v, Relaxed);
    }
    {
        let mut viewed = VIEWED.lock().unwrap_or_else(|e| e.into_inner());
        *viewed = Some(Viewed::after(*viewed, crate::frame::current()));
    }
    {
        let mut j = JITTER.lock().unwrap_or_else(|e| e.into_inner());
        let j = j.get_or_insert([f32::MAX, f32::MIN, f32::MAX, f32::MIN]);
        *j = [j[0].min(jitter[0]), j[1].max(jitter[0]), j[2].min(jitter[1]), j[3].max(jitter[1])];
    }
    {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::debug!(
                render = format_args!("{}x{}", render[0], render[1]),
                upscale = format_args!("{}x{}", upscale[0], upscale[1]),
                jitter = format_args!("{} {}", jitter[0], jitter[1]),
                motion_scale = format_args!("{} {}", title_scale[0], title_scale[1]),
                frame_ms = title_frame_ms,
                pre_exposure = title_pre_exposure,
                reset,
                exposure_given = !exposure.is_null(),
                upscaler = ctx.answer.name(),
                "upscaler: the title's first upscaler dispatch"
            );
        }
    }
    #[cfg(feature = "diagnostics")]
    asked(
        Asked {
            resources: [color, depth, vectors, exposure, reactive, resource(TRANSPARENCY), out].map(|r| r as usize),
            sizes: [render[0], render[1], upscale[0], upscale[1]],
            reset,
            sound: [
                title_pre_exposure.is_finite() && title_pre_exposure > 0.0,
                title_frame_ms.is_finite() && title_frame_ms > 0.0,
            ],
        },
        title_pre_exposure,
        title_frame_ms,
    );
    if let Answer::Xess(xess) = &ctx.answer {
        TITLE_MASKS.ask(crate::xess::masks_wanted());
        return crate::xess::dispatch(xess, ctx.flags, desc, title_list);
    }
    // FSR reads both masks.
    let bias = ctx.answer.is_dlss().then(|| MaskFor::now(NGX.get().and_then(|ngx| ngx.preset_override)));
    TITLE_MASKS.ask(bias.is_none_or(MaskFor::any));
    if let Answer::Fsr(fsr) = &ctx.answer {
        return crate::fsr::dispatch(fsr, ctx.flags, desc, title_list);
    }
    let Some(ngx) = ngx() else {
        if ngx_lost() {
            // (Said by `ngx_was_lost`.)
            SKIPPED.fetch_add(1, Relaxed);
        }
        return FFX_ERROR;
    };
    // NGX is given usable values only; the diagnostics above have the title's.
    let (scale, odd_scale) = crate::ffx::sanitize_motion_scale(title_scale);
    let (pre_exposure, odd_pre_exposure) = crate::ffx::sanitize_pre_exposure(title_pre_exposure);
    let (frame_ms, odd_frame_ms) = crate::ffx::sanitize_frame_ms(title_frame_ms);
    if odd_jitter || odd_scale || odd_pre_exposure || odd_frame_ms {
        #[cfg(feature = "diagnostics")]
        SANITIZED_SCALARS.fetch_add(1, Relaxed);
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(
                jitter = ?title_jitter,
                motion_scale = ?title_scale,
                pre_exposure = title_pre_exposure,
                frame_ms = title_frame_ms,
                "DLSS: dispatch scalars that were not finite or out of range were replaced (said once)"
            );
        }
    }
    // Numbered before anything can skip it, so the dispatch after a skipped
    // one is known not to follow the history ([`crate::ffx::History`]).
    let dispatch = ctx.dispatches.fetch_add(1, Relaxed).wrapping_add(1);
    if !fits_output(render, upscale) {
        SKIPPED.fetch_add(1, Relaxed);
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(
                render = format_args!("{}x{}", render[0], render[1]),
                output = format_args!("{}x{}", upscale[0], upscale[1]),
                "DLSS: a dispatch recorded nothing; its render size is larger than its output, which NGX does not \
                 take, and the output keeps what it had (said once; counted)"
            );
        }
        return FFX_ERROR;
    }
    if ctx.resized(render, upscale) {
        crate::rr::on_size_changed();
    }
    // The camera's planes, field of view and depth direction, for ray
    // reconstruction's guides and for frame generation alike.
    let planes: [f32; 2] = [read(desc, 0x19C), read(desc, 0x1A0)];
    let fov: f32 = read(desc, 0x1A4);
    let depth_inverted = ctx.flags & FFX_DEPTH_INVERTED != 0;
    let camera = camera_given().then(|| Lens::of_dispatch(planes, fov, depth_inverted)).flatten();
    // Read before the title's list is locked: the card's room is a system
    // query under a lock of its own.
    let rr = crate::rr::active().then(|| RrInputs {
        scene: depth as usize,
        list_kind: crate::list::kind_of(title_list),
        frame: crate::list::frame_of(title_list).unwrap_or_else(crate::frame::current),
        water_frame: water.as_ref().map(|w| w.0),
        headroom: crate::cardmem::headroom(),
        planes,
        fov,
        depth_inverted,
    });
    if let Some(rr) = &rr {
        if reset {
            // A camera cut: a G-buffer pass drawn before this frame shows
            // another view.
            crate::rr::reset_guides(Some(rr.frame));
        }
    } else if leave_ray_reconstruction(ctx, &RR_HOLDERS).is_some() {
        crate::rr::forget();
    }
    let mut code = FFX_ERROR;
    let mut ran = false;
    let (title_depth, title_vectors, title_out) = (depth, vectors, out);
    let title_inputs = [color, depth, vectors, exposure];
    let clean_side = crate::upscaler_clean::before(title_list);
    crate::list::with_state_for_upscaler(title_list, |list, state| {
        ran = true;
        if rr.is_some() {
            // The list ends its frame's G-buffer passes at its submission
            // (`crate::rr::OnList::dispatch_submitted`).
            list.rr.note_dispatch();
        }
        let found = (input(list, color), input(list, depth), input(list, vectors), output(list, out));
        let (Some(color), Some(depth), Some(vectors), Some(out)) = found else {
            SKIPPED.fetch_add(1, Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::warn!(
                    colour = found.0.is_some(),
                    depth = found.1.is_some(),
                    motion_vectors = found.2.is_some(),
                    output = found.3.is_some(),
                    "DLSS: a dispatch recorded nothing; a resource the title named has no host copy (false), and the \
                     output keeps what it had (said once; counted)"
                );
            }
            return;
        };
        // SAFETY: host copies of title resources, alive through this call.
        let borrowed = unsafe { (ID3D12Resource::from_raw_borrowed(&color), ID3D12Resource::from_raw_borrowed(&vectors)) };
        let clean = match (clean_side, borrowed) {
            (Some(side), (Some(texture), Some(moved))) => {
                let area = if ctx.flags & FFX_DISPLAY_RESOLUTION_MV != 0 { upscale } else { render };
                crate::upscaler_clean::record(
                    list,
                    side,
                    state,
                    crate::upscaler_clean::Input::new(texture, render, named(0x18), crate::ffx::Slot::Color),
                    crate::upscaler_clean::Input::new(moved, area, named(0x78), crate::ffx::Slot::MotionVectors),
                )
            }
            _ => [None, None],
        };
        // The list keeps the copies.
        let color = clean[0].as_ref().map_or(color, Interface::as_raw);
        let vectors = clean[1].as_ref().map_or(vectors, Interface::as_raw);
        let exposure = input(list, exposure);
        if exposure.is_none() {
            NO_EXPOSURE.fetch_add(1, Relaxed);
        }
        let pass = Pass {
            ngx,
            ctx,
            list,
            dispatch,
            title_reset: reset,
            inputs: Inputs { color, depth, vectors, exposure, out, jitter, scale, render, pre_exposure, frame_ms, camera },
            upscale,
            auto_exposure: ctx.flags & FFX_AUTO_EXPOSURE != 0 || exposure.is_none(),
        };
        let bias = bias.unwrap_or(MaskFor::NEITHER);
        let named = Reactive { mask: reactive, stated: reactive_state, title_inputs, title_out, render };
        let mask = Mask::of(list, bias.any(), &named);
        let (mut done, by) = upscale_pass(&pass, state, rr.as_ref(), bias, &mask);
        let by_rr = by == By::RayReconstruction;
        if done.reset.is_none() && !crate::fsrfg::device_removed() && enlarge(&pass, state) {
            done.recorded = true;
            code = FFX_OK;
        }
        if let Some(reset) = done.reset {
            EVALUATED.fetch_add(1, Relaxed);
            RESETS.fetch_add(u64::from(reset), Relaxed);
            code = FFX_OK;
            let hdr = ctx.flags & FFX_HDR != 0;
            if !stabilises(by_rr) {
                // Not for ray reconstruction's picture; the stabiliser's
                // history starts again behind it.
                crate::stabilise::skipped();
            } else {
                crate::stabilise::record(
                    list,
                    state,
                    &crate::stabilise::Frame {
                        output: out,
                        vectors: pass.inputs.vectors,
                        render,
                        upscale,
                        vectors_scale: scale,
                        vectors_at_output: ctx.flags & FFX_DISPLAY_RESOLUTION_MV != 0,
                        vectors_jittered: ctx.flags & FFX_MV_JITTERED != 0,
                        hdr,
                        reset,
                    },
                );
            }
            crate::sharpen::record(list, state, out, hdr, by_rr);
            // The frame's depth, motion vectors and camera, for the frame
            // generated at its present.
            crate::dlssfg::dispatched(
                list,
                title_list,
                &crate::dlssfg::Dispatched {
                    depth: title_depth,
                    vectors: title_vectors,
                    render,
                    upscale,
                    vectors_scale: scale,
                    jitter,
                    reset,
                    planes,
                    fov,
                    depth_inverted,
                    vectors_jittered: ctx.flags & FFX_MV_JITTERED != 0,
                    vectors_at_output: ctx.flags & FFX_DISPLAY_RESOLUTION_MV != 0,
                },
            );
        }
        if done.recorded {
            crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
        }
    });
    if !ran {
        SKIPPED.fetch_add(1, Relaxed);
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(
                list = format_args!("{:#x}", title_list as usize),
                "DLSS: a dispatch recorded nothing; the list the title named has no host list, and the output keeps \
                 what it had (said once; counted)"
            );
        }
    }
    code
}

#[cfg(test)]
#[test]
fn the_bias_mask_goes_to_preset_f_or_where_asked_for() {
    let given = |switch, preset| {
        let of = MaskFor::of(switch, preset);
        [of.super_resolution, of.ray_reconstruction]
    };
    for preset in [None, Some(PRESET_F), Some(PRESET_K), Some(PRESET_L), Some(PRESET_M)] {
        assert_eq!(given(None, preset), [preset == Some(PRESET_F), false], "{preset:?}");
        assert_eq!(given(Some(false), preset), [false, false], "{preset:?}");
        assert_eq!(given(Some(true), preset), [true, true], "{preset:?}");
    }
    assert_eq!(parse_preset(Some("F")), Ok(Some(PRESET_F)));
}

#[cfg(test)]
#[test]
fn the_titles_mask_switch_is_set_only_in_the_object_the_table_names() {
    // Its other bytes are never written.
    let read = |object: &[AtomicU8; 0x100]| -> Vec<(usize, u8)> {
        object.iter().map(|b| b.load(Relaxed)).enumerate().filter(|b| b.1 != 7).collect()
    };
    let object: [AtomicU8; 0x100] = std::array::from_fn(|i| AtomicU8::new(if i == 0x98 { 0 } else { 7 }));
    let at = object.as_ptr() as usize;

    let masks = TitleMasks::new();
    masks.seen(at);
    masks.ask(true);
    assert_eq!(read(&object), [(0x98, 0)], "the title's code is as it was");

    masks.placed(at, 0x98);
    masks.ask(true);
    assert_eq!(read(&object), [(0x98, 0)], "the title has not shown its object");
    masks.seen(at);
    for asked in [true, true, false, true] {
        masks.ask(asked);
        assert_eq!(read(&object), [(0x98, u8::from(asked))]);
    }

    object[0x98].store(0, Relaxed);
    let other = TitleMasks::new();
    other.placed(at + 0x100, 0x98);
    other.seen(at);
    other.seen(at + 0x100);
    other.ask(true);
    assert_eq!(read(&object), [(0x98, 0)], "another object leaves the masks out for good");
}

#[cfg(test)]
#[test]
fn a_mask_is_one_channel_over_the_whole_frame() {
    use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::*};
    let of = |format, width, height| D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: width,
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    let render = [1280, 720];
    for format in [DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8_TYPELESS] {
        assert!(fits_as_mask(&of(format, 1280, 720), render));
        // Made for the most the render size can be.
        assert!(fits_as_mask(&of(format, 1920, 1080), render));
        assert!(!fits_as_mask(&of(format, 1279, 720), render));
        assert!(!fits_as_mask(&of(format, 1280, 719), render));
    }
    for other in [DXGI_FORMAT_R8_UINT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R11G11B10_FLOAT] {
        assert!(!fits_as_mask(&of(other, 1280, 720), render), "{other:?}");
    }
    let flat = of(DXGI_FORMAT_R8_UNORM, 1280, 720);
    for (what, other) in [
        ("a buffer", D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, ..flat }),
        ("a volume", D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE3D, ..flat }),
        ("an array", D3D12_RESOURCE_DESC { DepthOrArraySize: 2, ..flat }),
        ("smaller levels", D3D12_RESOURCE_DESC { MipLevels: 2, ..flat }),
        ("levels unsaid", D3D12_RESOURCE_DESC { MipLevels: 0, ..flat }),
        ("samples", D3D12_RESOURCE_DESC { SampleDesc: DXGI_SAMPLE_DESC { Count: 4, Quality: 0 }, ..flat }),
    ] {
        assert!(!fits_as_mask(&other, render), "{what}");
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use std::sync::{Arc, Barrier, Mutex};

    use super::{
        Answer, BIAS_MASK, Context, FeatureKind, MaskUse, Placed, PreExposures, Shape, Slot, after_ray_reconstruction, default_preset,
        ensure_feature, feature_fits, feature_shape_for_create, find_or_make, fits_output, hint_preset,
        hold_ray_reconstruction, leave_ray_reconstruction, bind_mask, mask_use, parse_negate_jitter, parse_preset, perf_quality,
        prepare_mask, preset_for_mode, retire, should_release_sr, stabilises, with_mask_moved,
    };
    use super::{render_size_for_mode, DLSS, DITTO, FSR};
    use crate::ffx::History;
    use crate::mfg::Arch;
    use crate::object::This;

    // `NVSDK_NGX_PerfQuality_Value`, in the header's order.
    const MAX_PERF: i32 = 0;
    const BALANCED: i32 = 1;
    const MAX_QUALITY: i32 = 2;
    const ULTRA_PERFORMANCE: i32 = 3;
    const ULTRA_QUALITY: i32 = 4;
    const DLAA: i32 = 5;
    const MODES: [i32; 6] = [MAX_PERF, BALANCED, MAX_QUALITY, ULTRA_PERFORMANCE, ULTRA_QUALITY, DLAA];
    // NGX's render-preset hint numbers: A is 1, so K is 11, L 12, M 13.
    const K: u32 = 11;
    const L: u32 = 12;
    const M: u32 = 13;

    #[test]
    fn dlss_ultra_performance_uses_the_nearest_third_of_the_output() {
        let scale = f64::from(1.0f32 / 3.0);
        assert_eq!(render_size_for_mode(DLSS, 1920, 1080, scale), (640, 360));
        assert_eq!(render_size_for_mode(DLSS, 3440, 1440, scale), (1147, 480));
        assert_eq!(render_size_for_mode(DLSS, 1, 1, scale), (1, 1));
        assert_eq!(render_size_for_mode(DLSS, 1922, 1082, scale), (641, 361));
    }

    #[test]
    fn other_upscalers_and_dlss_modes_keep_the_tile_grid() {
        let ultra_performance = f64::from(1.0f32 / 3.0);
        assert_eq!(
            render_size_for_mode(FSR, 1920, 1080, ultra_performance),
            (640, 368)
        );
        assert_eq!(
            render_size_for_mode(DITTO, 1920, 1080, ultra_performance),
            (640, 368)
        );
        assert_eq!(
            render_size_for_mode(DLSS, 1920, 1080, 2.0 / 3.0),
            (1280, 720)
        );
    }

    #[test]
    fn a_lone_super_resolution_frame_after_ray_reconstruction_is_stabilised() {
        let alone = crate::rr::Alone::new();
        alone.active();
        crate::rr::note_used();
        assert!(!stabilises(true), "a frame ray reconstruction upscaled");
        // One frame falls back to super resolution: ray reconstruction is
        // still said to run, but this frame is super resolution's.
        crate::rr::fell_back(crate::rr::Fallback::Stale);
        assert!(crate::rr::running());
        assert!(stabilises(false), "the fallback frame");
    }

    #[test]
    fn ray_reconstruction_is_asked_a_model_only_where_one_is_named() {
        use super::{RR_PRESET_D as D, RR_PRESET_E as E, RR_PRESET_F as F, rr_preset_of, rr_preset_says};
        // NVIDIA's header: `NVSDK_NGX_RayReconstruction_Hint_Render_Preset`.
        assert_eq!([super::RR_PRESET_DEFAULT, D, E, F], [0, 4, 5, 6]);
        assert_eq!(
            [Some("d"), Some("e"), Some("f"), Some("default"), Some("g"), None].map(rr_preset_of),
            [Some(D), Some(E), Some(F), Some(0), None, None]
        );
        // Unnamed: NGX's own choice at every mode and on every adapter. Named: that one at every mode.
        for arch in [Arch::AmpereTuring, Arch::Ada, Arch::Blackwell, Arch::Other] {
            for mode in MODES {
                let asks = |named| hint_preset(FeatureKind::RayReconstruction, arch, None, named, mode);
                assert_eq!([None, Some(0), Some(D), Some(E), Some(F)].map(asks), [0, 0, D, E, F], "{arch:?} {mode}");
            }
        }
        assert_eq!(rr_preset_says(None), "NGX's default preset");
        assert_eq!(rr_preset_says(Some(0)), "NGX's default preset (LARP_DLSS_RR_PRESET)");
        assert_eq!(rr_preset_says(Some(F)), "preset F (LARP_DLSS_RR_PRESET)");
    }

    #[test]
    fn only_a_platform_error_under_ray_reconstruction_loses_ngx() {
        use super::{PLATFORM_ERROR, loses_ngx};
        assert_eq!(PLATFORM_ERROR, 0xBAD0_0002);
        assert!(loses_ngx(FeatureKind::RayReconstruction, PLATFORM_ERROR));
        // Super resolution's is of its frame alone, as any other result of either.
        assert!(!loses_ngx(FeatureKind::SuperResolution, PLATFORM_ERROR));
        for result in [1, 0xBAD0_0000, 0xBAD0_0001, 0xBAD0_0003, 0xBAD0_0005, 0xBAD0_000B, 0xBAD0_000F] {
            assert!(!loses_ngx(FeatureKind::RayReconstruction, result), "{result:#x}");
        }
    }

    /// Runs `check` in a test process of its own: what it sets stays set for
    /// a run.
    fn in_own_process(check: impl FnOnce()) {
        const CHILD: &str = "TEST_LARP_DLSS_ALONE";
        let thread = std::thread::current();
        let name = thread.name().expect("named libtest thread");
        if std::env::var(CHILD).as_deref() == Ok(name) {
            check();
            return;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(CHILD, name)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("test result: ok. 1 passed;"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn a_lost_ngx_is_called_by_nobody_again_and_dlss_answers_no_more() {
        in_own_process(|| {
            assert!(super::NGX.set(fake::ngx()).is_ok());
            assert!(super::ngx().is_some() && super::ready(super::DLSS), "positive control");
            let feature = || super::Feature {
                handle: 1,
                params: fake::params() as usize,
                history: Default::default(),
                last_evaluation_us: Default::default(),
                rr_history: crate::rr::HistoryToken::new(),
            };
            drop(feature());
            let released = super::RELEASED.load(Relaxed);
            assert_eq!(released, 1, "positive control: released through NGX");
            let feature = feature();
            // As the evaluation that failed does: lost under the lock, said outside.
            let lose = |result| {
                if let Some(held) = super::lock() {
                    held.lose_ngx();
                }
                super::ngx_was_lost(result);
            };
            lose(super::PLATFORM_ERROR);
            assert!(super::ngx_lost() && super::lock().is_none(), "the lock is given for no call");
            assert!(super::ngx().is_none(), "frame generation and the features' release ask here");
            assert!(!super::ready(super::DLSS));
            let why = super::why_missing(super::DLSS).expect("the status line's reason");
            assert!(why.contains("0xbad00002"), "{why}");
            // A feature let go afterwards is not released through NGX.
            drop(feature);
            assert_eq!(super::RELEASED.load(Relaxed), released);
            // Said and set once.
            lose(1);
            assert_eq!(super::why_missing(super::DLSS), Some(why));
        });
    }

    /// A core that counts its calls for the whole process (the callers of
    /// `nobody_who_waited_for_the_evaluation_that_lost_ngx_calls_it_afterwards`
    /// are threads), and whose evaluation fails as the driver did when told to.
    mod lost {
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

        use super::super::{PLATFORM_ERROR, Params};

        /// The next evaluation is the one that fails.
        pub(super) static FAIL: AtomicBool = AtomicBool::new(false);
        /// It is inside the core, NGX's lock held.
        pub(super) static INSIDE: AtomicBool = AtomicBool::new(false);
        /// It may return.
        pub(super) static RETURN: AtomicBool = AtomicBool::new(false);
        /// Every call into the core but that one.
        pub(super) static CALLS: AtomicU32 = AtomicU32::new(0);

        pub(super) unsafe extern "C" fn get_params(out: *mut *mut Params) -> u32 {
            CALLS.fetch_add(1, SeqCst);
            // SAFETY: the caller's slot for the map.
            unsafe { out.write(super::fake::params()) };
            1
        }
        pub(super) unsafe extern "C" fn destroy(_: *mut Params) -> u32 {
            CALLS.fetch_add(1, SeqCst);
            1
        }
        pub(super) unsafe extern "C" fn create(_: *mut c_void, _: i32, _: *mut Params, handle: *mut *mut c_void) -> u32 {
            CALLS.fetch_add(1, SeqCst);
            // SAFETY: the caller's slot for the handle.
            unsafe { handle.write(std::ptr::without_provenance_mut(0x10)) };
            1
        }
        pub(super) unsafe extern "C" fn release(_: *mut c_void) -> u32 {
            CALLS.fetch_add(1, SeqCst);
            1
        }
        pub(super) unsafe extern "C" fn evaluate(_: *mut c_void, _: *const c_void, _: *const Params, _: *const c_void) -> u32 {
            if !FAIL.swap(false, SeqCst) {
                CALLS.fetch_add(1, SeqCst);
                return 1;
            }
            INSIDE.store(true, SeqCst);
            while !RETURN.load(SeqCst) {
                std::thread::yield_now();
            }
            PLATFORM_ERROR
        }

        /// Waits until `said` is true; not for ever, so that a thread that
        /// failed ends the test and does not hang it.
        pub(super) fn wait(said: impl Fn() -> bool) {
            let begun = std::time::Instant::now();
            while !said() {
                assert!(begun.elapsed().as_secs() < 30, "waited 30 s");
                std::thread::yield_now();
            }
        }
    }

    #[test]
    fn nobody_who_waited_for_the_evaluation_that_lost_ngx_calls_it_afterwards() {
        use std::sync::atomic::Ordering::SeqCst;
        in_own_process(|| {
            let core = super::Ngx {
                capability: lost::get_params,
                allocate: lost::get_params,
                destroy: lost::destroy,
                create: lost::create,
                evaluate: lost::evaluate,
                release: lost::release,
                ..fake::ngx()
            };
            assert!(super::NGX.set(core).is_ok());
            let ngx = super::ngx().expect("positive control: NGX is there");
            let feature = || super::Feature {
                handle: 1,
                params: fake::params() as usize,
                history: Default::default(),
                last_evaluation_us: Default::default(),
                rr_history: crate::rr::HistoryToken::new(),
            };
            // Each of the three has NGX in hand before the failure, as a
            // list that asked for it at its dispatch's start, and calls
            // while the failing evaluation is inside.
            let (ready, started) = (AtomicU32::new(0), AtomicU32::new(0));
            let begin = || {
                ready.fetch_add(1, SeqCst);
                lost::wait(|| lost::INSIDE.load(SeqCst));
                started.fetch_add(1, SeqCst);
            };
            std::thread::scope(|scope| {
                // Super resolution's evaluation, of a feature made before.
                let evaluating = scope.spawn(|| {
                    let (list, _log) = crate::host::pix_test_support::mock_host_list();
                    let (mut state, ctx) = (crate::draw::State::default(), context());
                    let first = super::super_resolve(&pass(ngx, &ctx, &list, 1), &mut state, &NO_MASK);
                    assert!(first.reset.is_some(), "positive control: made and evaluated");
                    begin();
                    super::super_resolve(&pass(ngx, &ctx, &list, 2), &mut state, &NO_MASK)
                });
                // The making of a feature.
                let making = scope.spawn(|| {
                    let (list, _log) = crate::host::pix_test_support::mock_host_list();
                    let (mut state, ctx) = (crate::draw::State::default(), context());
                    let asked = pass(ngx, &ctx, &list, 1).asked(FeatureKind::SuperResolution);
                    begin();
                    ensure_feature(ngx, &ctx, &ctx.sr, &list, &mut state, asked).0.is_some()
                });
                // A feature's release.
                let releasing = scope.spawn(|| {
                    drop(feature());
                    assert_eq!(super::RELEASED.load(Relaxed), 1, "positive control: released through NGX");
                    let going = feature();
                    begin();
                    drop(going);
                });
                lost::wait(|| ready.load(SeqCst) == 3);
                lost::FAIL.store(true, SeqCst);
                let failing = scope.spawn(|| {
                    let inputs = pass(ngx, &context(), &crate::host::pix_test_support::mock_host_list().0, 1).inputs;
                    let kind = FeatureKind::RayReconstruction;
                    super::evaluate(ngx, kind, &feature(), std::ptr::null_mut(), 1, false, &inputs, |_| ())
                });
                lost::wait(|| started.load(SeqCst) == 3);
                // They stand at the lock by now, or come to it later: behind the failure either way.
                std::thread::sleep(std::time::Duration::from_millis(100));
                assert!(!super::ngx_lost(), "positive control: not lost while the evaluation is inside");
                let calls = lost::CALLS.load(SeqCst);
                assert!(calls >= 5, "positive control: the core counts (a making, an evaluation, a release): {calls}");
                lost::RETURN.store(true, SeqCst);
                let failed = failing.join().unwrap();
                assert_eq!(failed.map(|(result, _)| result), Some(super::PLATFORM_ERROR));
                let done = evaluating.join().unwrap();
                assert_eq!(done, super::Upscaled { reset: None, recorded: true }, "super resolution answered");
                assert!(!making.join().unwrap(), "a feature was made");
                releasing.join().unwrap();
                assert!(super::ngx_lost());
                assert_eq!(lost::CALLS.load(SeqCst), calls, "NGX was called behind the evaluation that lost it");
                assert_eq!(super::RELEASED.load(Relaxed), 1, "a feature was released through it");
            });
        });
    }

    #[test]
    fn negate_jitter_flag_trims_environment_whitespace() {
        assert!(parse_negate_jitter(Some("negate")));
        assert!(parse_negate_jitter(Some(" negate \r\n")));
        assert!(!parse_negate_jitter(None));
        assert!(!parse_negate_jitter(Some("")));
        assert!(!parse_negate_jitter(Some("on")));
        assert!(!parse_negate_jitter(Some("negated")));
    }

    #[test]
    fn negate_jitter_word_ignores_case() {
        assert!(parse_negate_jitter(Some("NEGATE")));
        assert!(parse_negate_jitter(Some(" Negate\r")));
    }

    #[test]
    fn a_missed_dispatch_resets_history_once() {
        let history = History::default();
        assert!(history.needs_reset(1, false));
        history.evaluated(1, true);
        assert!(!history.needs_reset(2, false));
        // Dispatch 2 has no host list or input, so NGX never sees it.
        assert!(history.needs_reset(3, false));
        history.evaluated(3, true);
        assert!(!history.needs_reset(4, false));
    }

    #[test]
    fn a_failed_camera_cut_is_retried_on_the_next_evaluation() {
        let history = History::default();
        history.evaluated(1, true);
        assert!(history.needs_reset(2, true));
        history.evaluated(2, false);
        assert!(history.needs_reset(3, false));
        history.evaluated(3, false);
        assert!(history.needs_reset(4, false));
        history.evaluated(4, true);
        assert!(!history.needs_reset(5, false));
        assert!(History::default().needs_reset(5, false));
    }

    #[test]
    fn only_a_history_a_dispatch_does_not_follow_counts_as_skipped() {
        let history = History::default();
        // A new feature and one whose evaluation failed have no history to skip from.
        assert!(!history.skipped(1));
        history.evaluated(1, true);
        assert!(!history.skipped(2));
        assert!(history.skipped(3));
        history.evaluated(3, false);
        assert!(!history.skipped(4));
    }

    #[test]
    fn the_dlss_preset_is_a_letter_or_a_number_ngx_knows_else_refused() {
        // Unset or blank: none named, nothing to say.
        for value in [None, Some(""), Some("  "), Some("\t")] {
            assert_eq!(parse_preset(value), Ok(None), "{value:?}");
        }
        assert_eq!(parse_preset(Some("L")), Ok(Some(L)));
        assert_eq!(parse_preset(Some(" k ")), Ok(Some(K)));
        assert_eq!(parse_preset(Some("13")), Ok(Some(M)));
        assert_eq!(parse_preset(Some("0")), Ok(Some(0)));
        assert_eq!(parse_preset(Some("15")), Ok(Some(15)));
        // Refused, with the trimmed value for the warning: the caller asks the defaults.
        for value in ["Z", " z ", "KL", "16", "99", "-1", "1.5"] {
            assert_eq!(parse_preset(Some(value)), Err(value.trim()), "{value:?}");
        }
    }

    #[test]
    fn rtx_20_30_ask_k_at_every_mode() {
        for mode in MODES {
            assert_eq!(default_preset(Arch::AmpereTuring, mode), K, "mode {mode}");
        }
    }

    #[test]
    fn from_ada_on_the_preset_follows_nvidias_table_by_mode() {
        for arch in [Arch::Ada, Arch::Blackwell, Arch::Other] {
            for (mode, preset) in [
                (DLAA, K),
                (ULTRA_QUALITY, K),
                (MAX_QUALITY, K),
                (BALANCED, K),
                (MAX_PERF, M),
                (ULTRA_PERFORMANCE, L),
            ] {
                assert_eq!(default_preset(arch, mode), preset, "{arch:?} mode {mode}");
            }
        }
    }

    #[test]
    fn an_asked_preset_wins_over_the_default_at_every_mode() {
        for arch in [Arch::AmpereTuring, Arch::Ada, Arch::Blackwell, Arch::Other] {
            for mode in MODES {
                for asked in [0, K, L, M, 15] {
                    assert_eq!(preset_for_mode(arch, Some(asked), mode), asked, "{arch:?} mode {mode}");
                }
                assert_eq!(preset_for_mode(arch, None, mode), default_preset(arch, mode), "{arch:?} mode {mode}");
            }
        }
    }

    #[test]
    fn each_modes_ratio_gives_its_perf_quality_value() {
        // NVIDIA's render-to-output ratios per mode; Ultra Quality is asked as Quality.
        assert_eq!(perf_quality(1.0), DLAA);
        assert_eq!(perf_quality(0.77), MAX_QUALITY);
        assert_eq!(perf_quality(2.0 / 3.0), MAX_QUALITY);
        assert_eq!(perf_quality(0.58), BALANCED);
        assert_eq!(perf_quality(0.5), MAX_PERF);
        assert_eq!(perf_quality(1.0 / 3.0), ULTRA_PERFORMANCE);
    }

    /// A super resolution shape at a 1440p output.
    fn shape(render: [u32; 2], quality: i32, auto_exposure: bool) -> Shape {
        Shape { kind: FeatureKind::SuperResolution, render, output: [2560, 1440], quality, auto_exposure }
    }

    /// The same for ray reconstruction.
    fn rr(shape: Shape) -> Shape {
        Shape { kind: FeatureKind::RayReconstruction, ..shape }
    }

    #[test]
    fn a_feature_of_another_mode_is_made_again() {
        // Quality at 1440p, then Performance: the smaller render size alone would fit.
        let made = shape([1707, 960], MAX_QUALITY, false);
        assert!(!feature_fits(made, shape([1280, 720], MAX_PERF, false)));
        // A feature made at the output size (DLAA) does not answer Quality.
        assert!(!feature_fits(shape([2560, 1440], DLAA, false), shape([1707, 960], MAX_QUALITY, false)));
    }

    #[test]
    fn a_feature_of_the_same_mode_takes_a_render_size_up_to_its_own() {
        let made = shape([1707, 960], MAX_QUALITY, false);
        assert!(feature_fits(made, made));
        assert!(feature_fits(made, shape([1700, 956], MAX_QUALITY, false)));
        assert!(!feature_fits(made, shape([1708, 960], MAX_QUALITY, false)));
        assert!(!feature_fits(made, shape([1707, 961], MAX_QUALITY, false)));
    }

    #[test]
    fn rebuilding_within_one_mode_grows_each_axis_monotonically() {
        let made = shape([1280, 720], MAX_PERF, false);
        // Wider but shorter within the same mode keeps the taller height.
        let grown = feature_shape_for_create(Some(made), shape([1344, 704], MAX_PERF, false));
        assert_eq!(grown.render, [1344, 720]);
        assert!(feature_fits(grown, made));
        assert!(feature_fits(grown, shape([1344, 704], MAX_PERF, false)));
        // Switching modes or output size starts from the asked size, not the old one.
        let switched = feature_shape_for_create(Some(shape([2560, 1440], DLAA, false)), made);
        assert_eq!(switched.render, [1280, 720]);
        let other_out = Shape { output: [3840, 2160], ..made };
        assert_eq!(feature_shape_for_create(Some(shape([2000, 1120], MAX_PERF, false)), other_out).render, [1280, 720]);
    }

    #[test]
    fn a_feature_of_another_output_size_is_made_again() {
        let made = shape([1707, 960], MAX_QUALITY, false);
        let asked = Shape { output: [3840, 2160], ..made };
        assert!(!feature_fits(made, asked));
    }

    #[test]
    fn a_feature_that_finds_the_exposure_answers_either_way_one_that_does_not_only_with_a_texture() {
        let finds = shape([1707, 960], MAX_QUALITY, true);
        let given = shape([1707, 960], MAX_QUALITY, false);
        assert!(feature_fits(finds, given));
        assert!(feature_fits(finds, finds));
        assert!(!feature_fits(given, finds));
    }

    #[test]
    fn a_feature_renders_at_most_the_output_and_at_least_the_dispatch() {
        let out = [2560, 1440];
        let at = |render: [u32; 2]| shape(render, MAX_QUALITY, false);
        // The usual case: the dispatch's own size, under the output.
        assert_eq!(feature_shape_for_create(None, at([1707, 960])).render, [1707, 960]);
        // In place of one larger than the output: held to the output.
        assert_eq!(feature_shape_for_create(Some(at([3840, 2160])), at([1707, 960])).render, out);
        // Larger on one side: that side alone.
        assert_eq!(feature_shape_for_create(Some(at([3840, 720])), at([1707, 960])).render, [2560, 960]);
        // A dispatch past the one there: the dispatch's size.
        assert_eq!(feature_shape_for_create(Some(at([1280, 720])), at([1707, 960])).render, [1707, 960]);
        // Native: the output.
        assert_eq!(feature_shape_for_create(Some(at(out)), at(out)).render, out);
    }

    #[test]
    fn what_is_made_for_a_dispatch_that_fits_its_output_always_takes_it() {
        let sides = [1, 720, 1440];
        let sizes = || sides.into_iter().flat_map(|w| sides.map(|h| [w, h]));
        for output in sizes() {
            for render in sizes().filter(|&r| fits_output(r, output)) {
                let asked = Shape { output, ..shape(render, MAX_QUALITY, true) };
                for before in sizes() {
                    let made = feature_shape_for_create(Some(Shape { render: before, ..asked }), asked);
                    assert!(feature_fits(made, asked), "{before:?} then {asked:?}: {made:?}");
                    assert!(fits_output(made.render, output), "{before:?} then {asked:?}: {made:?}");
                }
            }
        }
    }

    #[test]
    fn a_render_size_past_the_output_on_either_side_does_not_fit_it() {
        assert!(fits_output([2560, 1440], [2560, 1440]));
        assert!(!fits_output([2561, 1440], [2560, 1440]));
        assert!(!fits_output([2560, 1441], [2560, 1440]));
        // Fewer pixels on one side do not make up for more on the other.
        assert!(!fits_output([1440, 2560], [2560, 1440]));
    }

    /// Stands for a feature: its number, and the locks it looks at when it is
    /// dropped (a feature's release takes the NGX lock).
    struct Probe {
        number: u32,
        locks: &'static Locks,
    }

    struct Locks {
        ngx: Mutex<()>,
        slot: Mutex<Slot<Probe>>,
        /// Each feature dropped: its number, and whether both locks were free.
        dropped: Mutex<Vec<(u32, bool)>>,
    }

    impl Locks {
        fn new() -> &'static Self {
            Box::leak(Box::new(Self { ngx: Mutex::new(()), slot: Mutex::new(Slot::Empty), dropped: Mutex::default() }))
        }

        fn ask(&'static self, asked: Shape, make: impl FnOnce(Shape) -> Option<u32>) -> (Option<u32>, bool) {
            let (feature, made) =
                find_or_make(&self.slot, &self.ngx, asked, None, |s| make(s).map(|number| Probe { number, locks: self }));
            (feature.map(|f| f.number), made)
        }
    }

    impl Drop for Probe {
        fn drop(&mut self) {
            let free = self.locks.ngx.try_lock().is_ok() && self.locks.slot.try_lock().is_ok();
            self.locks.dropped.lock().unwrap().push((self.number, free));
        }
    }

    #[test]
    fn a_feature_is_made_under_ngxs_lock_alone_and_kept() {
        let locks = Locks::new();
        let asked = shape([1280, 720], MAX_PERF, false);
        let made = locks.ask(asked, |s| {
            assert_eq!(s, asked);
            assert!(locks.ngx.try_lock().is_err(), "NGX's calls are serialised");
            assert!(locks.slot.try_lock().is_ok(), "the context's slot is locked across the call into NGX");
            Some(1)
        });
        assert_eq!(made, (Some(1), true));
        assert_eq!(locks.ask(asked, |_| panic!("made twice")), (Some(1), false));
        // Grown within the mode, and the one it replaces goes with no lock held.
        let taller = locks.ask(shape([1200, 736], MAX_PERF, false), |s| {
            assert_eq!(s.render, [1280, 736]);
            Some(2)
        });
        assert_eq!(taller, (Some(2), true));
        assert_eq!(*locks.dropped.lock().unwrap(), [(1, true)]);
    }

    #[test]
    fn a_refused_feature_is_asked_again_only_after_another_shape() {
        let locks = Locks::new();
        let (quality, perf) = (shape([1707, 960], MAX_QUALITY, false), shape([1280, 720], MAX_PERF, false));
        assert_eq!(locks.ask(perf, |_| Some(1)), (Some(1), true));
        assert_eq!(locks.ask(quality, |_| None), (None, true));
        // The one before it does not stay on the card, and goes with no lock held.
        assert_eq!(*locks.dropped.lock().unwrap(), [(1, true)]);
        assert_eq!(locks.ask(quality, |_| panic!("asked again")), (None, false));
        assert_eq!(locks.ask(perf, |_| Some(2)), (Some(2), true));
        assert_eq!(locks.ask(quality, |_| Some(3)), (Some(3), true));
    }

    #[test]
    fn lists_that_miss_at_once_share_one_feature() {
        const LISTS: usize = 8;
        let locks = Locks::new();
        let (start, made) = (Barrier::new(LISTS), AtomicU32::new(0));
        let asked = shape([1280, 720], MAX_PERF, false);
        let ask = || {
            start.wait();
            locks.ask(asked, |_| {
                // Room for the others to miss and wait for NGX.
                (0..1000).for_each(|_| std::thread::yield_now());
                Some(made.fetch_add(1, Relaxed) + 1)
            })
        };
        let got: Vec<_> = std::thread::scope(|s| {
            let lists: Vec<_> = (0..LISTS).map(|_| s.spawn(ask)).collect();
            lists.into_iter().map(|list| list.join().unwrap()).collect()
        });
        assert!(got.iter().all(|(feature, _)| *feature == Some(1)), "{got:?}");
        assert_eq!(got.iter().filter(|(_, made_here)| *made_here).count(), 1, "{got:?}");
        assert!(locks.dropped.lock().unwrap().is_empty());
    }

    #[test]
    fn a_replaced_feature_lives_while_a_list_holds_it() {
        let locks = Locks::new();
        let (held, _) = find_or_make(&locks.slot, &locks.ngx, shape([1280, 720], MAX_PERF, false), None, |_| {
            Some(Probe { number: 1, locks })
        });
        locks.ask(shape([1707, 960], MAX_QUALITY, false), |_| Some(2));
        assert!(locks.dropped.lock().unwrap().is_empty());
        assert_eq!(held.as_ref().map(Arc::strong_count), Some(1), "the list's share is the last");
        drop(held);
        assert_eq!(*locks.dropped.lock().unwrap(), [(1, true)]);
    }

    const GIB: u64 = 1 << 30;

    #[test]
    fn super_resolutions_feature_goes_only_after_a_streak_and_with_little_room() {
        let after = super::SR_RELEASE_AFTER;
        let keep_both = super::SR_KEEP_BOTH_ROOM_BYTES;
        assert!(should_release_sr(Some(keep_both - 1), after, 0, false), "positive control");
        assert!(!should_release_sr(Some(keep_both), after, 0, false), "room for both");
        assert!(!should_release_sr(Some(GIB), after - 1, 0, false), "the streak is too short");
        assert!(!should_release_sr(None, after, 0, false), "room not known is no sign of a full card");
        let sticky = super::SR_RELEASE_STICKY_REMADE;
        assert!(should_release_sr(Some(GIB), after, sticky - 1, false));
        assert!(!should_release_sr(Some(GIB), after, sticky, false), "made again too often");
        // While guides were refused for the card's memory not long ago it stays, however long the streak.
        assert!(!should_release_sr(Some(keep_both - 1), after, 0, true));
        assert!(!should_release_sr(Some(0), 100 * after, 0, true));
    }

    #[test]
    fn a_feature_answers_its_own_kind_alone_and_ray_reconstruction_its_own_size_alone() {
        let made = shape([1707, 960], MAX_QUALITY, false);
        let smaller = shape([1700, 952], MAX_QUALITY, false);
        assert!(feature_fits(made, smaller));
        assert!(feature_fits(rr(made), rr(made)));
        assert!(!feature_fits(rr(made), rr(smaller)), "no render subrects");
        assert!(!feature_fits(made, rr(made)) && !feature_fits(rr(made), made), "the other kind's feature");
    }

    #[test]
    fn ray_reconstruction_is_made_for_the_size_asked_while_super_resolution_grows() {
        let before = shape([1707, 720], MAX_QUALITY, false);
        let asked = shape([1280, 960], MAX_QUALITY, false);
        assert_eq!(feature_shape_for_create(Some(before), asked).render, [1707, 960]);
        assert_eq!(feature_shape_for_create(Some(rr(before)), rr(asked)), rr(asked));
        assert_eq!(feature_shape_for_create(Some(rr(before)), asked), asked, "the other kind's size is not kept");
    }

    #[test]
    fn ray_reconstruction_is_asked_its_own_preset_whatever_super_resolution_is_asked() {
        for arch in [Arch::AmpereTuring, Arch::Ada, Arch::Blackwell, Arch::Other] {
            for mode in MODES {
                for asked in [None, Some(K), Some(M)] {
                    for named in [None, Some(super::RR_PRESET_F)] {
                        assert_eq!(
                            hint_preset(FeatureKind::RayReconstruction, arch, asked, named, mode),
                            named.unwrap_or(0)
                        );
                        assert_eq!(
                            hint_preset(FeatureKind::SuperResolution, arch, asked, named, mode),
                            preset_for_mode(arch, asked, mode)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn each_feature_starts_anew_after_frames_the_other_kind_answered() {
        // Dispatches 1 and 2 to ray reconstruction, 3 to super resolution, 4 back.
        let (with_guides, without) = (History::default(), History::default());
        assert!(with_guides.needs_reset(1, false));
        with_guides.evaluated(1, true);
        assert!(!with_guides.needs_reset(2, false));
        with_guides.evaluated(2, true);
        assert!(without.needs_reset(3, false), "never evaluated");
        without.evaluated(3, true);
        assert!(with_guides.needs_reset(4, false), "it missed dispatch 3");
    }

    /// A stand-in for NGX's core and its parameter maps, each test thread's
    /// own: what was set last under each name, and the calls made.
    mod fake {
        use std::cell::{Cell, RefCell};
        use std::collections::HashMap;
        use std::ffi::{CStr, c_void};

        use super::super::{LAYOUTS, Ngx, Params};

        thread_local! {
            static SET: RefCell<HashMap<String, u64>> = RefCell::default();
            static CREATED: RefCell<Vec<i32>> = RefCell::default();
            static EVALUATED: Cell<u32> = const { Cell::new(0) };
            static REFUSES: Cell<bool> = const { Cell::new(false) };
            static REFUSED_WIDTH: Cell<Option<(u32, u32)>> = const { Cell::new(None) };
        }

        fn set(name: *const u8, value: u64) {
            // SAFETY: `Map`'s setters pass a terminated name.
            let name = unsafe { CStr::from_ptr(name.cast()) }.to_str().unwrap().to_owned();
            SET.with_borrow_mut(|s| s.insert(name, value));
        }
        unsafe extern "C" fn set_pointer(_: *mut Params, name: *const u8, v: *const c_void) {
            set(name, v as u64);
        }
        unsafe extern "C" fn set_resource(_: *mut Params, name: *const u8, v: *mut c_void) {
            set(name, v as u64);
        }
        unsafe extern "C" fn set_i32(_: *mut Params, name: *const u8, v: i32) {
            set(name, u64::from(v as u32));
        }
        unsafe extern "C" fn set_u32(_: *mut Params, name: *const u8, v: u32) {
            set(name, u64::from(v));
        }
        unsafe extern "C" fn set_f32(_: *mut Params, name: *const u8, v: f32) {
            set(name, u64::from(v.to_bits()));
        }
        unsafe extern "C" fn unused(_: *mut Params) {
            std::process::abort();
        }
        unsafe extern "C" fn get_params(out: *mut *mut Params) -> u32 {
            // SAFETY: the caller's slot for the map.
            unsafe { out.write(params()) };
            1
        }
        unsafe extern "C" fn destroy(_: *mut Params) -> u32 {
            1
        }
        unsafe extern "C" fn create(_: *mut c_void, feature: i32, _: *mut Params, handle: *mut *mut c_void) -> u32 {
            CREATED.with_borrow_mut(|c| c.push(feature));
            if REFUSES.get() {
                return 0xBAD0_0001;
            }
            if let Some((width, result)) = REFUSED_WIDTH.get()
                && given("Width") == Some(u64::from(width))
            {
                return result;
            }
            // SAFETY: the caller's slot for the handle.
            unsafe { handle.write(std::ptr::without_provenance_mut(0x10)) };
            1
        }
        unsafe extern "C" fn evaluate(_: *mut c_void, _: *const c_void, _: *const Params, _: *const c_void) -> u32 {
            EVALUATED.set(EVALUATED.get() + 1);
            1
        }
        unsafe extern "C" fn release(_: *mut c_void) -> u32 {
            1
        }

        /// A parameter map in [`LAYOUTS`]' first layout (leaked: a test's).
        pub(super) fn params() -> *mut Params {
            let layout = LAYOUTS[0];
            let mut table = [unused as *const () as usize; 17];
            table[layout.set_pointer] = set_pointer as *const () as usize;
            table[layout.set_d3d12] = set_resource as *const () as usize;
            table[layout.set_i32] = set_i32 as *const () as usize;
            table[layout.set_u32] = set_u32 as *const () as usize;
            table[layout.set_f32] = set_f32 as *const () as usize;
            Box::into_raw(Box::new(Params { vtable: Box::leak(Box::new(table)).as_ptr() }))
        }

        pub(super) fn ngx() -> Ngx {
            Ngx {
                capability: get_params,
                allocate: get_params,
                destroy,
                create,
                evaluate,
                release,
                layout: LAYOUTS[0],
                arch: crate::mfg::Arch::AmpereTuring,
                preset_override: None,
                rr_preset: None,
                negate_jitter: false,
                evaluation_us: Some(0),
            }
        }

        /// The value last set under `name`.
        pub(super) fn given(name: &str) -> Option<u64> {
            SET.with_borrow(|s| s.get(name).copied())
        }
        /// The features NGX was asked to make, by number.
        pub(super) fn created() -> Vec<i32> {
            CREATED.with_borrow(Clone::clone)
        }
        pub(super) fn evaluated() -> u32 {
            EVALUATED.get()
        }
        pub(super) fn refuse(yes: bool) {
            REFUSES.set(yes);
        }
        /// Refuses features of this render width with this result.
        pub(super) fn refuse_width(what: Option<(u32, u32)>) {
            REFUSED_WIDTH.set(what);
        }
    }

    const SR: i32 = super::NGX_FEATURE_SUPER_SAMPLING;
    const RR: i32 = super::NGX_FEATURE_RAY_RECONSTRUCTION;

    fn context() -> Context {
        Context::new(0, [2560, 1440], [2560, 1440], Answer::Dlss)
    }

    /// NGX's jitter sign, least phases and count of contexts go by the
    /// answer a context was made with, not by what another answer lacks.
    #[test]
    fn a_context_made_for_dlss_says_so() {
        let ctx = context();
        assert!(ctx.answer.is_dlss());
        assert_eq!(ctx.answer.name(), "DLSS");
    }

    /// The feature `slot` has, seen without a share in it.
    fn made(slot: &Mutex<Slot<super::Feature>>) -> Option<std::sync::Weak<super::Feature>> {
        match &*slot.lock().unwrap() {
            Slot::Made(_, feature) => Some(Arc::downgrade(feature)),
            _ => None,
        }
    }

    /// A render size no other test draws a G-buffer pass at.
    const RENDER: [u32; 2] = [1234, 694];

    fn pass<'a>(
        ngx: &'a super::Ngx,
        ctx: &'a Context,
        list: &'a crate::host::HostList,
        dispatch: u64,
    ) -> super::Pass<'a> {
        let null = std::ptr::null_mut();
        super::Pass {
            ngx,
            ctx,
            list,
            dispatch,
            title_reset: false,
            inputs: super::Inputs {
                color: null,
                depth: null,
                vectors: null,
                exposure: None,
                out: null,
                jitter: [0.0; 2],
                scale: [1.0; 2],
                render: RENDER,
                pre_exposure: 1.0,
                frame_ms: 16.0,
                camera: None,
            },
            upscale: [2560, 1440],
            auto_exposure: true,
        }
    }

    fn rr_inputs(list_kind: Option<u32>) -> super::RrInputs {
        super::RrInputs { scene: 0, list_kind, frame: 10, water_frame: crate::rr::water::enabled().then_some(10), headroom: None, planes: [0.1, 0.0], fov: 1.0, depth_inverted: true }
    }

    const NO_MASK: super::Mask =
        super::Mask { resource: std::ptr::null(), placed: Placed::No, host: None, usage: MaskUse::Left };

    const NEITHER: super::MaskFor = super::MaskFor::NEITHER;

    #[test]
    fn super_resolution_gets_the_mask_only_where_it_reads_it() {
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let host = std::ptr::without_provenance_mut(0x77);
        let mask = super::Mask { host: Some(host), usage: MaskUse::AsIs, ..NO_MASK };
        for (dispatch, wanted) in [(1, false), (2, true), (3, false)] {
            let bias = super::MaskFor { super_resolution: wanted, ray_reconstruction: !wanted };
            let (done, by) = super::upscale_pass(&pass(&ngx, &ctx, &list, dispatch), &mut state, None, bias, &mask);
            assert!(done.reset.is_some() && by == super::By::SuperResolution);
            assert_eq!(fake::given("DLSS.Input.Bias.Current.Color.Mask"), Some(if wanted { 0x77 } else { 0 }), "{dispatch}");
        }
    }

    #[test]
    fn the_upscaler_is_given_the_titles_lens() {
        use super::Lens;
        // Inverted depth: the title and OptiScaler both have the far one first.
        let inverted = Lens::of_dispatch([5000.0, 0.15], 0.8, true).unwrap();
        assert_eq!(inverted, Lens { near: 5000.0, far: 0.15, fov: 0.8 });
        assert_eq!(Lens::of_dispatch([0.15, 5000.0], 0.8, true), Some(inverted));
        assert_eq!(Lens::of_dispatch([0.15, 5000.0], 0.8, false), Some(Lens { near: 0.15, far: 5000.0, fov: 0.8 }));
        let endless = Lens::of_dispatch([f32::INFINITY, 0.15], 0.8, true).unwrap();
        assert!(endless.near.is_finite() && endless.near > 100_000.0 && endless.far == 0.15, "{endless:?}");
        for (planes, fov) in [([0.0, 0.0], 0.8), ([5000.0, 0.15], 0.0), ([5000.0, 0.15], f32::NAN), ([5000.0, 0.15], 4.0), ([f32::NAN, 0.15], 0.8)] {
            assert_eq!(Lens::of_dispatch(planes, fov, true), None, "{planes:?} {fov}");
        }

        let ngx = fake::ngx();
        let feature = super::Feature {
            handle: 1,
            params: fake::params() as usize,
            history: crate::ffx::History::default(),
            last_evaluation_us: super::AtomicU64::new(0),
            rr_history: crate::rr::HistoryToken::new(),
        };
        let null = std::ptr::null_mut();
        let inputs = |camera| super::Inputs {
            color: null,
            depth: null,
            vectors: null,
            exposure: None,
            out: null,
            jitter: [0.0; 2],
            scale: [1.0; 2],
            render: RENDER,
            pre_exposure: 1.0,
            frame_ms: 16.0,
            camera,
        };
        let names = ["FSR.cameraNear", "FSR.cameraFar", "FSR.cameraFovAngleVertical"];
        super::evaluate(&ngx, super::FeatureKind::SuperResolution, &feature, null, 1, false, &inputs(None), |_| {});
        assert_eq!(names.map(fake::given), [None; 3], "without a camera the upscaler's own values stand");
        super::evaluate(&ngx, super::FeatureKind::SuperResolution, &feature, null, 2, false, &inputs(Some(inverted)), |_| {});
        assert_eq!(names.map(fake::given), [5000.0f32, 0.15, 0.8].map(|v| Some(u64::from(v.to_bits()))));
    }

    #[test]
    fn a_gap_over_one_second_resets_only_the_next_dlss_evaluation() {
        let (mut ngx, ctx, other) = (fake::ngx(), context(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let mut check = |ctx: &Context, dispatch, now_us, expected| {
            ngx.evaluation_us = Some(now_us);
            let done = super::super_resolve(&pass(&ngx, ctx, &list, dispatch), &mut state, &NO_MASK);
            assert_eq!(done.reset, Some(expected), "dispatch {dispatch}");
            assert_eq!(fake::given("Reset"), Some(u64::from(expected)), "NGX dispatch {dispatch}");
        };
        check(&ctx, 1, 0, true);
        check(&ctx, 2, 16_000, false);
        check(&ctx, 3, 1_016_000, false); // Exactly one second.
        check(&other, 1, 1_900_000, true); // Cannot keep the first context's history alive.
        check(&ctx, 4, 2_016_001, true);
        check(&ctx, 5, 2_032_001, false);
        check(&other, 2, 2_048_001, false);
    }

    #[test]
    fn a_removed_device_is_not_given_to_ngx() {
        use crate::fsrfg::REMOVED_FOR_TEST;
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        REMOVED_FOR_TEST.set(true);
        let done = super::upscale_pass(&pass(&ngx, &ctx, &list, 1), &mut state, None, NEITHER, &NO_MASK);
        REMOVED_FOR_TEST.set(false);
        assert_eq!(done, (super::Upscaled { reset: None, recorded: false }, super::By::Nobody));
        assert!(fake::created().is_empty(), "a feature was made on a removed device");
        assert_eq!(fake::evaluated(), 0);
        // The control: with the device there it upscales, with its history begun anew.
        let (done, by) = super::upscale_pass(&pass(&ngx, &ctx, &list, 2), &mut state, None, NEITHER, &NO_MASK);
        assert_eq!((done.reset, by), (Some(true), super::By::SuperResolution));
        assert_eq!((fake::created(), fake::evaluated()), (vec![SR], 1));
    }

    #[test]
    fn a_feature_made_on_a_list_lives_until_the_list_is_done_even_if_the_frame_goes_without_it() {
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let asked = pass(&ngx, &ctx, &list, 1).asked(FeatureKind::RayReconstruction);
        let (feature, made_here) = ensure_feature(&ngx, &ctx, &ctx.rr, &list, &mut state, asked);
        assert!(made_here && feature.is_some());
        assert_eq!(fake::created(), [RR]);
        // The guides could not be made: nothing evaluates it, and the context lets it go.
        drop(feature);
        let seen = made(&ctx.rr).expect("kept by the context");
        drop(super::emptied(&ctx));
        assert_eq!(seen.strong_count(), 1, "its making is in the list, which has not run");
        drop(list);
        assert_eq!(seen.strong_count(), 0);
    }

    #[test]
    fn a_frame_without_a_gbuffer_never_asks_ngx_for_ray_reconstruction() {
        let alone = crate::rr::Alone::new();
        alone.active();
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let (no_gbuffer, queue) = (crate::rr::Fallback::NoGbuffer, crate::rr::Fallback::Queue);
        let before = [alone.fell_back(no_gbuffer), alone.fell_back(queue)];
        let pass = pass(&ngx, &ctx, &list, 1);
        let nothing = super::Upscaled { reset: None, recorded: false };
        assert_eq!(super::ray_reconstruct(&pass, &mut state, &rr_inputs(Some(0)), &NO_MASK), nothing);
        // A compute queue's list (type 2).
        assert_eq!(super::ray_reconstruct(&pass, &mut state, &rr_inputs(Some(2)), &NO_MASK), nothing);
        assert_eq!([alone.fell_back(no_gbuffer), alone.fell_back(queue)], before.map(|n| n + 1));
        assert!(fake::created().is_empty(), "a feature was made for a frame without guides");
        assert!(matches!(*ctx.rr.lock().unwrap(), Slot::Empty));
        assert!(!ctx.rr_held.load(Relaxed));
        // Super resolution answers the same dispatch.
        assert_eq!(super::super_resolve(&pass, &mut state, &NO_MASK).reset, Some(true));
        assert_eq!((fake::created(), fake::evaluated()), (vec![SR], 1));
    }

    #[test]
    fn a_refused_ray_reconstruction_is_not_asked_again_and_leaves_super_resolution_alone() {
        let alone = crate::rr::Alone::new();
        alone.active();
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let pass = pass(&ngx, &ctx, &list, 1);
        fake::refuse(true);
        let asked = pass.asked(FeatureKind::RayReconstruction);
        assert!(ensure_feature(&ngx, &ctx, &ctx.rr, &list, &mut state, asked).0.is_none());
        fake::refuse(false);
        let refused = crate::rr::Fallback::Refused;
        let before = alone.fell_back(refused);
        let nothing = super::Upscaled { reset: None, recorded: false };
        assert_eq!(super::ray_reconstruct(&pass, &mut state, &rr_inputs(Some(0)), &NO_MASK), nothing);
        assert_eq!(alone.fell_back(refused), before + 1, "told before the guides are looked for");
        assert_eq!(super::super_resolve(&pass, &mut state, &NO_MASK).reset, Some(true));
        assert_eq!(fake::created(), [RR, SR]);
    }

    #[test]
    fn a_refused_ray_reconstruction_is_asked_again_after_a_while_ever_less_often() {
        let alone = crate::rr::Alone::new();
        alone.active();
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let pass = pass(&ngx, &ctx, &list, 1);
        let asked = pass.asked(FeatureKind::RayReconstruction);
        let is_refused = || super::refused(&ctx.rr, asked);
        let mut wait = super::RR_RETRY_AFTER;
        for refusals in 1..=super::RR_RETRY_DOUBLINGS + 3 {
            // As the dispatch that NGX refuses leaves it.
            fake::refuse(true);
            let (feature, made_here) = ensure_feature(&ngx, &ctx, &ctx.rr, &list, &mut state, asked);
            assert!(feature.is_none());
            assert!(made_here);
            assert_eq!(ctx.rr_refusals.load(Relaxed), refusals);
            fake::refuse(false);
            // (No G-buffer here, so none of these comes to ask NGX.)
            for _ in 1..wait {
                super::ray_reconstruct(&pass, &mut state, &rr_inputs(Some(0)), &NO_MASK);
            }
            assert!(is_refused(), "refusal {refusals}: asked again too soon");
            super::ray_reconstruct(&pass, &mut state, &rr_inputs(Some(0)), &NO_MASK);
            assert!(!is_refused(), "refusal {refusals}: never asked again");
            assert!(matches!(*ctx.rr.lock().unwrap(), Slot::Empty));
            if refusals <= super::RR_RETRY_DOUBLINGS {
                wait *= 2;
            }
        }
        // This time NGX makes it.
        assert!(ensure_feature(&ngx, &ctx, &ctx.rr, &list, &mut state, asked).0.is_some());
    }

    #[test]
    fn a_ray_reconstruction_streak_does_not_cancel_a_refused_features_wait() {
        let ctx = context();
        let asked = shape([1280, 720], MAX_PERF, false);
        *ctx.sr.lock().unwrap() = Slot::Refused(asked);
        ctx.sr_refusals.store(1, Relaxed);
        ctx.rr_streak.store(super::SR_RELEASE_AFTER - 1, Relaxed);
        super::after_ray_reconstruction(&ctx, Some(GIB), || false);
        assert!(super::refused(&ctx.sr, asked));
        assert!(!super::waiting(&ctx, shape([1200, 720], MAX_PERF, false)));
        assert_eq!(ctx.sr_refused_for.load(Relaxed), 0);
        assert!(super::waiting(&ctx, asked));
    }

    #[test]
    fn a_refused_super_resolution_is_asked_again_after_a_while_ever_less_often() {
        let _alone = crate::rr::Alone::new();
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let mut dispatch = 0;
        let mut upscale = |ctx: &Context, render: [u32; 2]| {
            dispatch += 1;
            let mut pass = pass(&ngx, ctx, &list, dispatch);
            pass.inputs.render = render;
            super::super_resolve(&pass, &mut state, &NO_MASK)
        };
        // A refusal of the moment: one for good ends DLSS for the run, and that mark is the process's.
        const OUT_OF_GPU_MEMORY: u32 = 0xBAD0_000D;
        let card_full = |width: u32| fake::refuse_width(Some((width, OUT_OF_GPU_MEMORY)));
        let refused_twice = [super::RR_RETRY_AFTER, 2 * super::RR_RETRY_AFTER];
        card_full(RENDER[0]);
        assert_eq!(upscale(&ctx, RENDER), super::Upscaled { reset: None, recorded: true }, "NGX is asked");
        for (n, wait) in refused_twice.into_iter().enumerate() {
            assert_eq!(ctx.sr_refusals.load(Relaxed), n as u32 + 1);
            for _ in 1..wait {
                assert_eq!(upscale(&ctx, RENDER), super::Upscaled::default(), "asked again too soon");
            }
            // The last refusal is over once the card has room.
            if n == 1 {
                fake::refuse_width(None);
            }
            let done = upscale(&ctx, RENDER);
            assert!(done.recorded, "never asked again");
            assert_eq!(done.reset, (n == 1).then_some(true), "made after refusal {n}, its history new");
        }
        assert_eq!((ctx.sr_refusals.load(Relaxed), fake::created()), (0, vec![SR; 3]), "asked once and twice again");
        // Another size is asked for at once, refused or not.
        for width in [RENDER[0] + 8, RENDER[0] + 16] {
            card_full(width);
            assert_eq!(upscale(&ctx, [width, RENDER[1]]), super::Upscaled { reset: None, recorded: true });
        }
        fake::refuse_width(None);
        assert!(!super::DLSS_REFUSED.load(Relaxed), "a full card ended DLSS for the run");
        assert_eq!(ctx.rr_refusals.load(Relaxed), 0, "ray reconstruction's count is its own");
    }

    #[test]
    fn a_refusal_after_a_request_that_changed_has_the_whole_first_wait() {
        let alone = crate::rr::Alone::new();
        alone.active();
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let first = pass(&ngx, &ctx, &list, 1).asked(FeatureKind::RayReconstruction);
        let shape = |less: u32| super::Shape { render: [first.render[0] - less, first.render[1]], ..first };
        // As the dispatch that asks NGX does.
        let mut ask = |refuse: bool, asked: super::Shape| {
            fake::refuse(refuse);
            let (feature, made_here) = ensure_feature(&ngx, &ctx, &ctx.rr, &list, &mut state, asked);
            assert!(made_here);
            assert_eq!(feature.is_none(), refuse);
        };
        let wait = |less, dispatches: u32| (0..dispatches).filter(|_| !super::waiting(&ctx, shape(less))).count();
        // Refused, and nearly asked again when the request changes and is met.
        ask(true, shape(0));
        assert_eq!(wait(0, super::RR_RETRY_AFTER - 1), 0);
        ask(false, shape(8));
        ask(true, shape(16));
        assert_eq!(wait(16, super::RR_RETRY_AFTER - 1), 0, "asked again too soon");
        // The same where the changed request is refused as well: twice the wait.
        ask(true, shape(24));
        assert_eq!(wait(24, super::RR_RETRY_AFTER * 2 - 1), 0, "asked again too soon");
        assert_eq!(wait(24, 1), 1);
        fake::refuse(false);
    }

    #[test]
    fn a_frame_without_guides_of_its_own_restarts_the_next_evaluations_history() {
        let alone = crate::rr::Alone::new();
        alone.active();
        let (ngx, ctx_a, ctx_b) = (fake::ngx(), context(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let asked_a = pass(&ngx, &ctx_a, &list, 1).asked(FeatureKind::RayReconstruction);
        let asked_b = pass(&ngx, &ctx_b, &list, 1).asked(FeatureKind::RayReconstruction);
        let feature_a = ensure_feature(&ngx, &ctx_a, &ctx_a.rr, &list, &mut state, asked_a).0.expect("feature A");
        let feature_b = ensure_feature(&ngx, &ctx_b, &ctx_b.rr, &list, &mut state, asked_b).0.expect("feature B");
        let guide = crate::resource::copyback_tests::resource_interface;
        let guides =
            crate::rr::Guides {
                own: true,
                diffuse_albedo: guide(),
                specular_albedo: guide(),
                normals_roughness: guide(),
                specular_hit_distance: None,
            };
        let mut reset = |ctx: &super::Context, feature: &super::Feature, dispatch, title_reset| {
            let pass = super::Pass { title_reset, ..pass(&ngx, ctx, &list, dispatch) };
            let done = super::evaluate_guided(&pass, &mut state, feature, &guides, None, &NO_MASK);
            assert_eq!(done.reset.map(u64::from), fake::given("Reset"), "what NGX is given is what is told");
            done.reset
        };
        assert_eq!(reset(&ctx_a, &feature_a, 1, false), Some(true), "feature A's first");
        assert_eq!(reset(&ctx_a, &feature_a, 2, false), Some(false), "feature A positive control");
        assert_eq!(reset(&ctx_b, &feature_b, 1, false), Some(true), "feature B's first");
        assert_eq!(reset(&ctx_b, &feature_b, 2, false), Some(false), "feature B positive control");

        // Context A's skipped prelude marks only A's token dirty; an interleaved
        // evaluation on context B must neither reset nor steal A's pending reset.
        crate::rr::prelude_skipped(&feature_a.rr_history, format_args!("context A prelude skipped"));
        assert_eq!(reset(&ctx_b, &feature_b, 3, false), Some(false), "context B stays clean");
        assert_eq!(reset(&ctx_a, &feature_a, 3, false), Some(true), "context A still resets");
        assert_eq!(reset(&ctx_a, &feature_a, 4, false), Some(false), "once");

        // A camera cut's own reset answers it too.
        crate::rr::prelude_skipped(&feature_a.rr_history, format_args!("context A camera cut"));
        assert_eq!(reset(&ctx_a, &feature_a, 5, true), Some(true));
        assert_eq!(reset(&ctx_a, &feature_a, 6, false), Some(false));
    }

    #[test]
    fn an_unreadable_gbuffer_frame_takes_the_guides_of_the_frame_before_and_keeps_the_history() {
        use crate::rr::Fallback::{Queue, Stale};
        let alone = crate::rr::Alone::new();
        alone.active();
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        // Ray reconstruction answered dispatch 1, of frame 9, with its own guides.
        let asked = pass(&ngx, &ctx, &list, 1).asked(FeatureKind::RayReconstruction);
        let feature = ensure_feature(&ngx, &ctx, &ctx.rr, &list, &mut state, asked).0.expect("feature");
        let guide = crate::resource::copyback_tests::resource_interface;
        let own = crate::rr::Guides { own: true, diffuse_albedo: guide(), specular_albedo: guide(), normals_roughness: guide(), specular_hit_distance: None };
        assert_eq!(
            super::evaluate_guided(&pass(&ngx, &ctx, &list, 1), &mut state, &feature, &own, None, &NO_MASK).reset,
            Some(true)
        );
        let before = crate::rr::keep_converted_guides(RENDER, 9);
        // Dispatch 2, of frame 10 (`rr_inputs`): the latest G-buffer pass is of frame 5.
        crate::rr::gbuffer::submit_for_test(RENDER, 5);
        let (stale, evaluated) = (alone.fell_back(Stale), fake::evaluated());
        let done = super::ray_reconstruct(&pass(&ngx, &ctx, &list, 2), &mut state, &rr_inputs(Some(0)), &NO_MASK);
        assert_eq!(done, super::Upscaled { reset: Some(false), recorded: true }, "answered, its history kept");
        assert_eq!(fake::evaluated(), evaluated + 1);
        assert_eq!(fake::given("Reset"), Some(0));
        assert_eq!(
            fake::given("DLSS.Input.DiffuseAlbedo"),
            Some(windows::core::Interface::as_raw(&before[0]) as u64),
            "frame 9's guides"
        );
        assert_eq!(fake::given("GBuffer.Normals"), Some(windows::core::Interface::as_raw(&before[2]) as u64));
        assert_eq!(alone.fell_back(Stale), stale, "not a frame without it");
        assert!(list.rr.uses_guides(), "a conversion behind it waits for the next ExecuteCommandLists");
        assert!(fake::created() == [RR], "super resolution is not asked for");

        let nothing = super::Upscaled { reset: None, recorded: false };
        let (other, _other_log) = crate::host::pix_test_support::mock_host_list();
        // A compute queue's list (type 2): the guides are written on the graphics queue only.
        let queue = alone.fell_back(Queue);
        assert_eq!(super::ray_reconstruct(&pass(&ngx, &ctx, &other, 3), &mut state, &rr_inputs(Some(2)), &NO_MASK), nothing);
        assert_eq!(alone.fell_back(Queue), queue + 1);
        // Guides converted four frames before frame 10: too far.
        drop(crate::rr::keep_converted_guides(RENDER, 6));
        assert_eq!(super::ray_reconstruct(&pass(&ngx, &ctx, &other, 3), &mut state, &rr_inputs(Some(0)), &NO_MASK), nothing);
        assert_eq!(alone.fell_back(Stale), stale + 1);
        assert!(!other.rr.uses_guides());
    }

    #[test]
    fn a_frame_whose_feature_is_refused_is_not_counted_as_given_other_guides() {
        use crate::rr::Fallback::{Refused, Stale};
        let alone = crate::rr::Alone::new();
        alone.active();
        let (ngx, mut state) = (fake::ngx(), crate::draw::State::default());
        let counts = || [alone.stood_in(Stale), alone.fell_back(Refused)];
        let mut counted = |refuse| {
            let ctx = context();
            let (list, _log) = crate::host::pix_test_support::mock_host_list();
            drop(crate::rr::keep_converted_guides(RENDER, 9));
            crate::rr::gbuffer::submit_for_test(RENDER, 5);
            let before = counts();
            fake::refuse(refuse);
            super::ray_reconstruct(&pass(&ngx, &ctx, &list, 1), &mut state, &rr_inputs(Some(0)), &NO_MASK);
            fake::refuse(false);
            let after = counts();
            [after[0] - before[0], after[1] - before[1]]
        };
        assert_eq!(counted(true), [0, 1], "refused: one fallback");
        assert_eq!(counted(false), [1, 0], "answered with frame 9's guides");
    }

    #[test]
    fn guides_stand_in_only_once_the_list_that_converts_them_is_submitted() {
        let alone = crate::rr::Alone::new();
        alone.active();
        let (ngx, ctx) = (fake::ngx(), context());
        let mut state = crate::draw::State::default();
        // Ray reconstruction answered a frame before: its history goes on.
        let (first, _log) = crate::host::pix_test_support::mock_host_list();
        let asked = pass(&ngx, &ctx, &first, 1).asked(FeatureKind::RayReconstruction);
        let feature = ensure_feature(&ngx, &ctx, &ctx.rr, &first, &mut state, asked).0.expect("feature");
        let guide = crate::resource::copyback_tests::resource_interface;
        let own = crate::rr::Guides { own: true, diffuse_albedo: guide(), specular_albedo: guide(), normals_roughness: guide(), specular_hit_distance: None };
        let done = super::evaluate_guided(&pass(&ngx, &ctx, &first, 1), &mut state, &feature, &own, None, &NO_MASK);
        assert_eq!(done.reset, Some(true));
        // The next dispatch, of frame 10 (`rr_inputs`), whose latest G-buffer pass is of
        // frame 5: asked again until it is answered, as one missed starts the history again.
        let mut dispatch = || {
            let (list, _log) = crate::host::pix_test_support::mock_host_list();
            crate::rr::gbuffer::submit_for_test(RENDER, 5);
            super::ray_reconstruct(&pass(&ngx, &ctx, &list, 2), &mut state, &rr_inputs(Some(0)), &NO_MASK)
        };
        let nothing = super::Upscaled { reset: None, recorded: false };
        drop(crate::rr::keep_new_guides(RENDER));

        // Recorded, and let go without running.
        let (converts, _converts_log) = crate::host::pix_test_support::mock_host_list();
        crate::rr::convert_in_for_test(&converts, 9);
        converts.rr.clear();
        converts.rr.guides_submitted();
        assert_eq!(dispatch(), nothing, "let go");

        // Recorded, but the reading list comes first.
        crate::rr::convert_in_for_test(&converts, 9);
        assert_eq!(dispatch(), nothing, "not submitted yet");

        // Submitted, as the host's submission says it (`rr::hardware_test` has that).
        converts.rr.guides_submitted();
        let answered = super::Upscaled { reset: Some(false), recorded: true };
        assert_eq!(dispatch(), answered, "frame 9's guides, its history kept");
    }

    #[test]
    fn no_guides_of_before_a_reset_stand_in() {
        use crate::rr::Fallback::Stale;
        let alone = crate::rr::Alone::new();
        alone.active();
        let (ngx, ctx) = (fake::ngx(), context());
        let mut state = crate::draw::State::default();
        let nothing = super::Upscaled { reset: None, recorded: false };
        // Dispatch of frame 10 (`rr_inputs`) whose latest G-buffer pass is of
        // frame 5: its own guides are stale, frame 9's could stand in.
        let mut stood_in = |title_reset: bool| {
            let (list, _log) = crate::host::pix_test_support::mock_host_list();
            crate::rr::gbuffer::submit_for_test(RENDER, 5);
            let pass = super::Pass { title_reset, ..pass(&ngx, &ctx, &list, 4) };
            let done = super::ray_reconstruct(&pass, &mut state, &rr_inputs(Some(0)), &NO_MASK);
            (done != nothing, list.rr.uses_guides())
        };
        drop(crate::rr::keep_converted_guides(RENDER, 9));
        assert_eq!(stood_in(false), (true, true), "positive control");

        // The title asks for a reset at this dispatch: no stand-in.
        drop(crate::rr::keep_converted_guides(RENDER, 9));
        let stale = alone.fell_back(Stale);
        assert_eq!(stood_in(true), (false, false), "the title's reset");
        assert_eq!(alone.fell_back(Stale), stale + 1);

        // A camera cut at frame 10, then frame 10 without its own guides.
        drop(crate::rr::keep_converted_guides(RENDER, 9));
        crate::rr::reset_guides(Some(10));
        assert_eq!(stood_in(false), (false, false), "converted before the cut");
        assert_eq!(alone.fell_back(Stale), stale + 2);
    }

    #[test]
    fn ray_reconstructions_parameters_never_keep_a_mask_or_a_camera_of_before() {
        let map = super::Map { params: fake::params(), layout: super::LAYOUTS[0] };
        let at = |n: usize| std::ptr::without_provenance_mut(n);
        map.set_resource(c"DLSS.Input.Bias.Current.Color.Mask", at(0x99));
        let camera = ([[1.0; 4]; 4], [[2.0; 4]; 4]);
        super::rr_parameters(&map, [at(1), at(2), at(3)], at(4), Some(&camera), std::ptr::null_mut());
        assert_eq!(fake::given("DLSS.Input.Bias.Current.Color.Mask"), Some(0));
        assert_eq!(fake::given("DLSS.Input.DiffuseAlbedo"), Some(1));
        assert_eq!(fake::given("DLSS.Input.SpecularAlbedo"), Some(2));
        assert_eq!(fake::given("GBuffer.Normals"), Some(3));
        assert_eq!(fake::given("DLSSD.SpecularHitDistance"), Some(4));
        for name in ["GBuffer.Roughness", "GBuffer.SpecularMvec"] {
            assert_eq!(fake::given(name), Some(0), "{name}");
        }
        assert_eq!(fake::given("WorldToViewMatrix"), Some(camera.0.as_ptr() as u64));
        assert_eq!(fake::given("ViewToClipMatrix"), Some(camera.1.as_ptr() as u64));
        // Without camera matrices, DLSS-RR requires SpecularHitDistance to be null.
        super::rr_parameters(&map, [at(1), at(2), at(3)], at(4), None, at(0x55));
        assert_eq!(fake::given("DLSSD.SpecularHitDistance"), Some(0));
        assert_eq!([fake::given("WorldToViewMatrix"), fake::given("ViewToClipMatrix")], [Some(0); 2]);
        assert_eq!(fake::given("DLSS.Input.Bias.Current.Color.Mask"), Some(0x55), "a mask given is set");
        for name in ["DLSS.Input.Bias.Current.Color.Subrect.Base.X", "DLSS.Input.Bias.Current.Color.Subrect.Base.Y"] {
            assert_eq!(fake::given(name), Some(0), "{name}: read from its top left");
        }
    }

    /// The names and values are those of NVIDIA's public headers.
    #[test]
    fn frame_generation_is_told_all_that_nvidias_own_call_tells() {
        let map = super::Map { params: fake::params(), layout: super::LAYOUTS[0] };
        crate::dlssfg::same_for_all_frames(&map);
        let number = |name| fake::given(name).map(|bits| f32::from_bits(bits as u32));
        assert_eq!(number("DLSSG.MinRelativeLinearDepthObjectSeparation"), Some(40.0));
        // No vector counts as missing, a pixel that stands still least of all.
        assert_eq!(number("DLSSG.MvecInvalidValue"), Some(f32::MAX));
        for (name, value) in [
            ("DLSSG.AutomodeOverrideReset", 0),
            ("DLSSG.CameraMotionIncluded", 1),
            ("DLSSG.NotRenderingGameFrames", 0),
            ("DLSSG.OrthoProjection", 0),
            ("DLSSG.MvecDilated", 0),
            ("DLSSG.MenuDetectionEnabled", 0),
        ] {
            assert_eq!(fake::given(name), Some(value), "{name}");
        }
    }

    #[test]
    fn ray_reconstruction_is_given_the_reactive_mask_as_super_resolution_is() {
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let pass = pass(&ngx, &ctx, &list, 1);
        let asked = pass.asked(FeatureKind::RayReconstruction);
        let feature = ensure_feature(&ngx, &ctx, &ctx.rr, &list, &mut state, asked).0.expect("a feature");
        let guide = crate::resource::copyback_tests::resource_interface;
        let guides = crate::rr::Guides {
            own: true,
            diffuse_albedo: guide(),
            specular_albedo: guide(),
            normals_roughness: guide(),
            specular_hit_distance: None,
        };
        let host = std::ptr::without_provenance_mut(0x77);
        let readable = super::Mask { host: Some(host), usage: MaskUse::AsIs, ..NO_MASK };
        let unreadable = super::Mask { host: Some(host), usage: MaskUse::Left, ..NO_MASK };
        let mask = || fake::given("DLSS.Input.Bias.Current.Color.Mask");
        let mut guided = |mask: &super::Mask| {
            super::evaluate_guided(&pass, &mut state, &feature, &guides, None, mask).reset.is_some()
        };
        assert!(guided(&readable));
        assert_eq!(mask(), Some(0x77), "ray reconstruction is given the mask");
        assert!(guided(&unreadable));
        assert_eq!(mask(), Some(0), "one left out is not given, and the frame before's is not kept");
        assert!(guided(&readable));
        assert!(guided(&NO_MASK));
        assert_eq!(mask(), Some(0), "none named");
        // Super resolution, positive control: the same mask, the same parameter.
        assert!(super::super_resolve(&pass, &mut state, &readable).reset.is_some());
        assert_eq!(mask(), Some(0x77), "super resolution is given the mask");
    }

    /// A result that names the system, the driver or the feature library ends
    /// DLSS for the run; one that may be of the request does not, nor anything
    /// of ray reconstruction's.
    #[test]
    fn only_a_refusal_no_other_request_changes_ends_dlss_for_the_run() {
        use super::{FeatureKind::*, refused_for_run, result_name};
        let lasting = ["FeatureNotSupported", "OutOfDate", "Denied", "NotImplemented"];
        for code in 0xBAD0_0000..=0xBAD0_0012 {
            let name = result_name(code).expect("a named failure").name;
            let ends = lasting.contains(&name);
            assert_eq!(refused_for_run(SuperResolution, code, true), ends, "{name}, made before");
            let first = ends || name == "UnableToInitializeFeature";
            assert_eq!(refused_for_run(SuperResolution, code, false), first, "{name}, never made");
            assert!(!refused_for_run(RayReconstruction, code, false), "{name}");
        }
        assert!(!refused_for_run(SuperResolution, 1, false), "Success with no handle");
    }

    /// One size NGX does not take leaves DLSS as it is: that size is not asked
    /// again, and the next one is made.
    #[test]
    fn a_size_refused_as_an_invalid_parameter_leaves_the_next_size_to_dlss() {
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let mut ask = |render| {
            let asked = shape(render, MAX_PERF, true);
            let (feature, made_here) = ensure_feature(&ngx, &ctx, &ctx.sr, &list, &mut state, asked);
            (feature.is_some(), made_here)
        };
        const ODD: [u32; 2] = [1281, 721];
        fake::refuse_width(Some((ODD[0], 0xBAD0_0005)));
        assert_eq!(ask([1280, 720]), (true, true));
        assert_eq!(ask(ODD), (false, true));
        assert_eq!(ask(ODD), (false, false), "asked again for the size it refused");
        assert_eq!(ask([1280, 720]), (true, true));
        assert_eq!(fake::created(), [SR, SR, SR]);
        assert!(!super::DLSS_REFUSED.load(Relaxed), "one size ended DLSS for the run");
        fake::refuse_width(None);
    }

    #[test]
    fn the_default_goes_on_to_fsr_and_dlss_asked_by_name_to_the_titles_own() {
        use super::{DEFAULT, DITTO, DLSS, FSR, OWN, XESS, answering};
        let all = |_| true;
        let refused = |u| u != DLSS;
        assert_eq!(answering(DEFAULT, all), DLSS);
        assert_eq!(answering(DEFAULT, refused), FSR);
        assert_eq!(answering(DEFAULT, |u| !matches!(u, DLSS | FSR)), OWN);
        assert_eq!(answering(DLSS, all), DLSS);
        assert_eq!(answering(DLSS, refused), OWN);
        for other in [OWN, FSR, DITTO, XESS] {
            assert_eq!(answering(other, refused), other);
        }
        // XeSS answers where it is asked for by name alone: never as the
        // default, whatever else is missing, and where it is not ready the
        // title's own answers, not the next in a line.
        assert_eq!(answering(DEFAULT, |u| u == XESS), OWN);
        assert_eq!(answering(XESS, all), XESS);
        assert_eq!(answering(XESS, |u| u != XESS), OWN);
        assert_eq!(answering(XESS, |_| false), OWN);
    }

    #[test]
    fn each_kind_is_made_with_its_own_number_and_hints() {
        let (ngx, ctx) = (fake::ngx(), context());
        let asked = shape([1280, 720], MAX_PERF, true);
        assert!(super::make_feature(&ngx, &ctx, std::ptr::null_mut(), asked).is_some());
        assert_eq!(fake::given("DLSS.Hint.Render.Preset.Performance"), Some(u64::from(K)));
        assert_eq!(fake::given("DLSS.Denoise.Mode"), None, "super resolution is asked no denoiser");
        assert!(super::make_feature(&ngx, &ctx, std::ptr::null_mut(), rr(asked)).is_some());
        assert_eq!(fake::given("RayReconstruction.Hint.Render.Preset.Performance"), Some(0));
        assert_eq!(fake::given("DLSS.Denoise.Mode"), Some(1));
        assert_eq!(fake::given("DLSS.Roughness.Mode"), Some(1));
        assert_eq!(fake::given("DLSS.Use.HW.Depth"), Some(1));
        assert_eq!(fake::created(), [SR, RR]);
    }

    #[test]
    fn a_refusal_while_waiting_for_the_sr_slot_prevents_release() {
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        assert!(super::super_resolve(&pass(&ngx, &ctx, &list, 1), &mut state, &NO_MASK).reset.is_some());
        let due = || ctx.rr_streak.store(super::SR_RELEASE_AFTER - 1, Relaxed);
        // Model a refusal published by the last holder of the slot.
        // A question before taking the lock would still see no refusal.
        due();
        after_ray_reconstruction(&ctx, Some(GIB), || {
            matches!(ctx.sr.try_lock(), Err(std::sync::TryLockError::WouldBlock))
        });
        assert!(made(&ctx.sr).is_some());
        assert!(!ctx.sr_released_for_rr.load(Relaxed));
        due();
        after_ray_reconstruction(&ctx, Some(GIB), || false);
        assert!(made(&ctx.sr).is_none(), "without a refusal the same streak releases it");
        assert!(ctx.sr_released_for_rr.load(Relaxed));
    }

    #[test]
    fn each_context_counts_its_own_remakes_of_super_resolution() {
        let (ngx, ctx, other) = (fake::ngx(), context(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let mut answer = |ctx: &Context, dispatch| {
            assert!(super::super_resolve(&pass(&ngx, ctx, &list, dispatch), &mut state, &NO_MASK).reset.is_some());
        };
        // As many dispatches in a row with ray reconstruction as the next look takes.
        let streak_in = |ctx: &Context, room, guides_refused| {
            ctx.rr_streak.store(0, Relaxed);
            (0..super::SR_RELEASE_AFTER).for_each(|_| after_ray_reconstruction(ctx, room, || guides_refused));
        };
        let streak = |ctx: &Context, room| streak_in(ctx, room, false);
        answer(&ctx, 1);
        answer(&other, 1);
        streak(&ctx, None);
        assert!(made(&ctx.sr).is_some(), "let go with the card's room not known");
        streak(&ctx, Some(4 * GIB));
        assert!(made(&ctx.sr).is_some(), "let go with room for both");
        streak_in(&ctx, Some(GIB), true);
        assert!(made(&ctx.sr).is_some(), "let go in a run whose guides were refused for memory");
        for remade in 1..=super::SR_RELEASE_STICKY_REMADE {
            streak(&ctx, Some(GIB));
            assert!(made(&ctx.sr).is_none(), "kept with little room, remade {remade}");
            answer(&ctx, u64::from(remade) + 1);
            assert_eq!(ctx.sr_remade.load(Relaxed), remade);
        }
        streak(&ctx, Some(GIB));
        assert!(made(&ctx.sr).is_some(), "let go though made again too often");
        assert_eq!(other.sr_remade.load(Relaxed), 0);
        streak(&other, Some(GIB));
        assert!(made(&other.sr).is_none(), "another context's remakes count here");
    }

    #[test]
    fn the_last_context_to_leave_ray_reconstruction_is_told_so() {
        let holders = std::sync::atomic::AtomicUsize::new(0);
        let (a, b) = (context(), context());
        assert_eq!(leave_ray_reconstruction(&a, &holders), None, "nothing to let go");
        hold_ray_reconstruction(&a, &holders);
        hold_ray_reconstruction(&a, &holders);
        hold_ray_reconstruction(&b, &holders);
        assert_eq!(holders.load(Relaxed), 2, "a context counts once");
        *a.rr.lock().unwrap() = Slot::Refused(rr(shape([1280, 720], MAX_PERF, false)));
        a.rr_streak.store(7, Relaxed);
        assert_eq!(leave_ray_reconstruction(&a, &holders), Some(false));
        assert!(matches!(*a.rr.lock().unwrap(), Slot::Empty), "a refusal is forgotten too");
        assert_eq!(a.rr_streak.load(Relaxed), 0);
        assert_eq!(leave_ray_reconstruction(&a, &holders), None);
        assert_eq!(leave_ray_reconstruction(&b, &holders), Some(true));
    }

    #[test]
    fn the_last_context_destroyed_takes_the_gbuffer_passes_with_it() {
        const RENDER: [u32; 2] = [1280, 720];
        let alone = crate::rr::Alone::new();
        alone.active();
        let kept = || {
            use crate::rr::gbuffer::{Found, latest_submitted_for};
            matches!(latest_submitted_for(RENDER), Found::Matched(_))
        };
        let (holders, contexts) = (std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(2));
        let (a, b) = (context(), context());
        crate::rr::gbuffer::submit_for_test(RENDER, 5);
        retire(&a, &holders, &contexts);
        assert!(kept(), "another context is left, and none held anything");
        // The last, which no dispatch ever made a holder.
        retire(&b, &holders, &contexts);
        assert_eq!((contexts.load(Relaxed), kept()), (0, false));

        // The last holder, with a context left beside it.
        contexts.store(2, Relaxed);
        crate::rr::gbuffer::submit_for_test(RENDER, 6);
        hold_ray_reconstruction(&a, &holders);
        assert!(kept(), "positive control");
        retire(&a, &holders, &contexts);
        assert_eq!((holders.load(Relaxed), contexts.load(Relaxed), kept()), (0, 1, false));
    }

    #[test]
    fn a_context_notes_a_change_of_either_size_once() {
        let ctx = context();
        assert!(ctx.resized([1280, 720], [2560, 1440]), "the first");
        assert!(!ctx.resized([1280, 720], [2560, 1440]));
        assert!(ctx.resized([1707, 960], [2560, 1440]));
        assert!(ctx.resized([1707, 960], [3840, 2160]));
        assert!(ctx.resized([960, 1707], [2160, 3840]), "both at once, sides swapped");
        assert!(!ctx.resized([960, 1707], [2160, 3840]));
    }

    /// A title resource numbered `n`, never read.
    fn title(n: usize) -> This {
        std::ptr::without_provenance(n * 0x100)
    }

    // `FfxApiResourceState`s; the legacy D3D12 states they stand for are
    // unordered access 0x8, non-pixel read 0x40, pixel read 0x80 and render
    // target 0x4.
    const COMMON: u32 = 1 << 0;
    const WRITTEN: u32 = 1 << 1;
    const COMPUTE_READ: u32 = 1 << 2;
    const PIXEL_READ: u32 = 1 << 3;
    const RENDER_TARGET: u32 = 1 << 8;

    /// [`mask_use`] beside colour 1, depth 2, motion vectors 3, exposure 4 and
    /// output 6.
    fn mask(resource: This, stated: u32, placed: Placed, has_host: bool) -> MaskUse {
        mask_use(resource, stated, placed, has_host, &[1, 2, 3, 4].map(title), title(6))
    }

    #[test]
    fn a_mask_not_readable_by_compute_is_moved_to_a_shader_resource() {
        for (stated, from) in [(WRITTEN, 0x8), (RENDER_TARGET, 0x4), (PIXEL_READ, 0x80), (COMMON, 0), (0, 0)] {
            assert_eq!(mask(title(5), stated, Placed::No, true), MaskUse::Moved { from, to: 0x40 }, "stated {stated:#x}");
        }
        for stated in [COMPUTE_READ, PIXEL_READ | COMPUTE_READ] {
            assert_eq!(mask(title(5), stated, Placed::No, true), MaskUse::AsIs, "stated {stated:#x}");
        }
    }

    #[test]
    fn a_placed_mask_stays_where_its_copy_left_it_and_is_left_out_when_the_copy_failed() {
        // What the title states is its own object's; the host's texture is in
        // the layout the copy wrote it in, whatever that says.
        for stated in [WRITTEN, RENDER_TARGET, COMPUTE_READ] {
            assert_eq!(mask(title(5), stated, Placed::Current, true), MaskUse::AsIs, "stated {stated:#x}");
            assert_eq!(mask(title(5), stated, Placed::Stale, true), MaskUse::Left, "stated {stated:#x}");
        }
    }

    #[test]
    fn a_mask_another_place_names_is_not_moved() {
        for (n, what) in [(1, "colour"), (2, "depth"), (3, "motion vectors"), (4, "exposure")] {
            assert_eq!(mask(title(n), WRITTEN, Placed::No, true), MaskUse::AsIs, "{what}");
        }
        // The output is written by the evaluation: not read by it too.
        for stated in [WRITTEN, COMPUTE_READ] {
            assert_eq!(mask(title(6), stated, Placed::No, true), MaskUse::Left, "stated {stated:#x}");
        }
    }

    #[test]
    fn jitter_phase_count_rounds_up_per_dlss_spec() {
        assert_eq!(super::jitter_phase_count(2560, 2560), 8);
        // Quality 2560/1707 => 8 * 1.4997^2 = 17.993 -> 18 (not truncated to 17).
        assert_eq!(super::jitter_phase_count(1707, 2560), 18);
        // Ultra Quality 2560/1972 => 8 * 1.2982^2 = 13.482 -> 14 (not 13).
        assert_eq!(super::jitter_phase_count(1972, 2560), 14);
        // Balanced 2560/1484 => 8 * 1.725^2 = 23.80 -> 24 (not 23).
        assert_eq!(super::jitter_phase_count(1484, 2560), 24);
        // Performance 2560/1280 => 32.
        assert_eq!(super::jitter_phase_count(1280, 2560), 32);
        // Supersampling / zero guards clamp to >= 1.
        assert_eq!(super::jitter_phase_count(8192, 1080), 1);
        assert_eq!(super::jitter_phase_count(0, 2560), 1);
    }

    /// What the title is told, from its query to the answer: NVIDIA's least
    /// counts where the ratio gives fewer, for DLSS alone.
    #[test]
    fn dlss_gets_at_least_the_jitter_positions_nvidia_asks_for() {
        for (render, display, [fsr, sr, rr]) in [
            // DLAA, Ultra Quality, Quality, Performance, Ultra Performance.
            (2560, 2560, [8, 16, 32]),
            (1972, 2560, [14, 16, 32]),
            (1707, 2560, [18, 18, 32]),
            (1280, 2560, [32, 32, 32]),
            (1280, 3840, [72, 72, 72]),
        ] {
            let told = |dlss, on| super::jitter_phase_count(render, display).max(super::least_phases(dlss, on));
            assert_eq!([told(false, false), told(true, false), told(true, true)], [fsr, sr, rr], "{render} to {display}");
            assert_eq!(told(false, true), fsr, "ray reconstruction left on beside FSR");
        }
        // Through the title's call, with a DLSS context.
        let context = Context::new(0, [2560, 1440], [2560, 1440], Answer::Dlss);
        let mut context = std::ptr::from_ref(&context).cast_mut().cast::<c_void>();
        let mut told = 0i32;
        let mut desc = [0u64; 4];
        desc[0] = super::QUERY_PHASE_COUNT;
        desc[2] = 2560 | 2560 << 32;
        desc[3] = std::ptr::from_mut(&mut told) as u64;
        assert_eq!(super::query(&mut context, desc.as_mut_ptr().cast()), super::FFX_OK);
        // (Another test may have ray reconstruction on meanwhile.)
        assert!(matches!(told, 16 | 32), "{told}");
    }

    #[test]
    fn no_mask_or_one_without_a_host_texture_is_left_out() {
        assert_eq!(mask(title(5), WRITTEN, Placed::No, false), MaskUse::Left);
        // None named, beside an exposure that is not named either.
        let inputs = [title(1), title(2), title(3), std::ptr::null()];
        assert_eq!(mask_use(std::ptr::null(), 0, Placed::No, false, &inputs, title(6)), MaskUse::Left);
    }

    #[test]
    fn a_moved_mask_goes_there_right_before_the_evaluation_and_back_right_after() {
        #[derive(Debug, PartialEq)]
        enum Did {
            Barrier(u32, u32),
            Evaluate,
        }
        let run = |mask| {
            let did = RefCell::new(Vec::new());
            let barrier = |from, to| did.borrow_mut().push(Did::Barrier(from, to));
            let result = with_mask_moved(mask, barrier, || {
                did.borrow_mut().push(Did::Evaluate);
                7
            });
            assert_eq!(result, 7, "the evaluation's result is given back");
            did.into_inner()
        };
        let moved = [Did::Barrier(0x8, 0x40), Did::Evaluate, Did::Barrier(0x40, 0x8)];
        assert_eq!(run(MaskUse::Moved { from: 0x8, to: 0x40 }), moved);
        assert_eq!(run(MaskUse::AsIs), [Did::Evaluate]);
        assert_eq!(run(MaskUse::Left), [Did::Evaluate]);
    }

    /// One super-resolution frame's mask handling against a parameter map that
    /// already holds `earlier`: what the map holds after, and how many
    /// placements, lookups, moves and mask writes were made.
    fn bias_mask_frame(wanted: bool, resource: This, stated: u32, host: bool, earlier: *mut c_void) -> (*mut c_void, usize, usize, usize) {
        let host_texture = 0x5000 as *mut c_void;
        let (prepared, moves) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
        let (_, host_mask, use_) = prepare_mask(
            wanted,
            || {
                prepared.set(prepared.get() + 1);
                (Placed::No, host.then_some(host_texture))
            },
            |placed, has_host| mask_use(resource, stated, placed, has_host, &[1, 2, 3, 4].map(title), title(6)),
        );
        let mut map = std::collections::HashMap::from([(BIAS_MASK.to_owned(), earlier)]);
        let mut writes = 0;
        with_mask_moved(use_, |_, _| moves.set(moves.get() + 1), || {
            bind_mask(use_, host_mask, |name, value| {
                writes += 1;
                map.insert(name.to_owned(), value);
            });
        });
        (map[BIAS_MASK], prepared.get(), moves.get(), writes)
    }

    #[test]
    fn the_bias_mask_switch_off_binds_null_and_prepares_nothing() {
        let earlier = 0x9000 as *mut c_void;
        // A readable title mask in a layout that would be moved: with the switch
        // off, nothing is placed, looked up or moved, and the earlier binding is cleared.
        assert_eq!(bias_mask_frame(false, title(5), WRITTEN, true, earlier), (std::ptr::null_mut(), 0, 0, 1));
        // On: placed and looked up once, moved there and back, bound to the host texture.
        assert_eq!(bias_mask_frame(true, title(5), WRITTEN, true, earlier), (0x5000 as *mut c_void, 1, 2, 1));
        assert_eq!(bias_mask_frame(true, title(5), COMPUTE_READ, true, earlier), (0x5000 as *mut c_void, 1, 0, 1));
        // None named, no host texture, or the output itself: null, never the earlier one.
        assert_eq!(bias_mask_frame(true, std::ptr::null(), 0, false, earlier), (std::ptr::null_mut(), 1, 0, 1));
        assert_eq!(bias_mask_frame(true, title(5), WRITTEN, false, earlier), (std::ptr::null_mut(), 1, 0, 1));
        assert_eq!(bias_mask_frame(true, title(6), WRITTEN, true, earlier), (std::ptr::null_mut(), 1, 0, 1));
    }

    #[test]
    fn a_moved_read_only_reactive_mask_orders_against_another_queues_read() {
        const COMPUTE_READ_STATE: u32 = 0x40;
        const COPY_SRC: u32 = 1 << 4;
        let texture = crate::resource::copyback_tests::host_texture();
        let [(dlss_list, _a), (other_queue, _b)] =
            std::array::from_fn(|_| crate::host::pix_test_support::mock_host_list());
        other_queue.uses(std::ptr::null(), &texture, COMPUTE_READ_STATE);
        dlss_list.uses(std::ptr::null(), &texture, COMPUTE_READ_STATE);

        // Read-only mask already in compute-read state: no temporary move,
        // so concurrent reads on the two host queues may overlap.
        let as_is = mask(title(5), COMPUTE_READ, Placed::No, true);
        assert_eq!(as_is, MaskUse::AsIs);
        super::note_moved_mask(&dlss_list, as_is, Some(&texture));
        assert!(!crate::host::touch_orders_lists(&dlss_list, &other_queue));

        // Read-only mask stated in COMMON (0), COPY_SRC, or PIXEL_READ: moved
        // around DLSS evaluation without writing it; cross-queue order must
        // hold in both directions.
        for (stated, from) in [(0, 0), (COMMON, 0), (COPY_SRC, 0x800), (PIXEL_READ, 0x80)] {
            let (moved_list, _c) = crate::host::pix_test_support::mock_host_list();
            moved_list.uses(std::ptr::null(), &texture, COMPUTE_READ_STATE);
            let m = mask(title(5), stated, Placed::No, true);
            assert_eq!(m, MaskUse::Moved { from, to: COMPUTE_READ_STATE }, "stated {stated:#x}");
            super::note_moved_mask(&moved_list, m, Some(&texture));
            assert!(
                crate::host::touch_orders_lists(&moved_list, &other_queue),
                "stated {stated:#x}"
            );
            assert!(
                crate::host::touch_orders_lists(&other_queue, &moved_list),
                "stated {stated:#x}"
            );
        }
    }

    #[test]
    fn the_report_tells_the_titles_pre_exposures_from_those_dlss_got() {
        let mut seen = PreExposures::default();
        assert_eq!(seen.to_string(), "pre-exposure in the title's dispatches none, 0 not finite, given to DLSS none");
        for title in [0.5, f32::NAN, 0.0, -2.0, f32::INFINITY, 4.0] {
            seen.title_has(title);
            seen.dlss_got(crate::ffx::sanitize_pre_exposure(title).0);
        }
        // Got: 0.5 and 4 as they are, 1 for each of the others.
        assert_eq!(seen.to_string(), "pre-exposure in the title's dispatches -2..4, 2 not finite, given to DLSS 0.5..4");
    }

    /// Evaluations A and B are recorded before A is submitted. A's
    /// conversion holds its pass: B keeps the history, and where A then
    /// skips after all, the next evaluation is told. A's knows no pass: B's
    /// `Reset`, recorded long before A's submission, is set.
    #[test]
    fn an_evaluation_recorded_beside_a_waiting_conversion_starts_the_history_again_where_that_knows_no_pass() {
        use crate::rr::Waits;
        let alone = crate::rr::Alone::new();
        alone.active();
        let (ngx, ctx) = (fake::ngx(), context());
        let (list, _log) = crate::host::pix_test_support::mock_host_list();
        let mut state = crate::draw::State::default();
        let asked = pass(&ngx, &ctx, &list, 1).asked(FeatureKind::RayReconstruction);
        let feature = ensure_feature(&ngx, &ctx, &ctx.rr, &list, &mut state, asked).0.expect("feature");
        let guide = crate::resource::copyback_tests::resource_interface;
        let own = crate::rr::Guides { own: true, diffuse_albedo: guide(), specular_albedo: guide(), normals_roughness: guide(), specular_hit_distance: None };
        let mut evaluate = |dispatch| {
            let done = super::evaluate_guided(&pass(&ngx, &ctx, &list, dispatch), &mut state, &feature, &own, None, &NO_MASK);
            assert_eq!(fake::given("Reset"), done.reset.map(u64::from));
            done.reset
        };
        assert_eq!(evaluate(1), Some(true), "the first");
        assert_eq!(evaluate(2), Some(false), "positive control");

        // A is dispatch 2, and its conversion waits with its pass picked; B
        // is dispatch 3.
        let kept = crate::rr::kept_beside_prelude_for_test();
        let waits = feature.rr_history.wait(Waits::Picked);
        assert_eq!(evaluate(3), Some(false), "A holds its G-buffer's targets");
        assert_eq!(crate::rr::kept_beside_prelude_for_test(), kept + 1, "counted");
        crate::rr::prelude_skipped(&feature.rr_history, format_args!("a test"));
        waits.submitted();
        assert_eq!(evaluate(4), Some(true), "told of the skip");
        assert_eq!(evaluate(5), Some(false), "once");

        // Submitted ahead of the next recording, or let go: the history goes on.
        for (dispatch, as_) in [(6, Waits::Picked), (8, Waits::Late)] {
            let waits = feature.rr_history.wait(as_);
            waits.submitted();
            drop(waits);
            assert_eq!(evaluate(dispatch), Some(false), "submitted");
            drop(feature.rr_history.wait(as_));
            assert_eq!(evaluate(dispatch + 1), Some(false), "let go");
        }

        // A's conversion knows no pass and may find none at its submission:
        // one conservative reset, which leaves no dirty token for the
        // following evaluation where it found one.
        let waits = feature.rr_history.wait(Waits::Late);
        assert_eq!(evaluate(10), Some(true), "another prelude may well skip");
        assert_eq!(crate::rr::kept_beside_prelude_for_test(), kept + 1, "not counted as kept");
        waits.submitted();
        assert_eq!(
            evaluate(11),
            Some(false),
            "successful submission leaves history clean"
        );
        // Beside both kinds at once, and again with only the sure one left.
        let (sure, unsure) = (feature.rr_history.wait(Waits::Picked), feature.rr_history.wait(Waits::Late));
        assert_eq!(evaluate(12), Some(true));
        drop(unsure);
        assert_eq!(evaluate(13), Some(false));
        drop(sure);
    }

    #[test]
    fn interleaved_rr_contexts_keep_history_resets_isolated() {
        let _alone = crate::rr::Alone::new();
        // Two independent contexts, each owning an RR feature's HistoryToken
        // and temporal History state.
        let token_a = crate::rr::HistoryToken::new();
        let token_b = crate::rr::HistoryToken::new();
        let history_a = crate::ffx::History::default();
        let history_b = crate::ffx::History::default();

        // Both features establish valid temporal history on dispatch 1.
        history_a.evaluated(1, true);
        history_b.evaluated(1, true);

        // Context A's deferred prelude skips at submission, marking only A's token.
        let prelude_a_token = token_a.clone();
        crate::rr::prelude_skipped(&prelude_a_token, format_args!("context A skipped"));

        // Context B records dispatch 2 before context A records again: B must
        // neither reset nor consume A's pending invalidation.
        let reset_b = history_b.needs_reset(2, super::guided_reset(&token_b, None, false));
        assert!(!reset_b, "context B must not inherit or consume context A's reset");
        history_b.evaluated(2, true);

        // Context A now records dispatch 2: A sees its pending reset once and
        // clears it for dispatch 3.
        let reset_a2 = history_a.needs_reset(2, super::guided_reset(&token_a, None, false));
        assert!(reset_a2, "context A must still reset after interleaved context B");
        history_a.evaluated(2, true);

        let reset_a3 = history_a.needs_reset(3, super::guided_reset(&token_a, None, false));
        assert!(!reset_a3, "context A's pending reset must be consumed once");

        // A title-requested reset (camera cut) also clears a pending dirty token.
        crate::rr::prelude_skipped(&prelude_a_token, format_args!("context A skipped again"));
        assert!(super::guided_reset(&token_a, None, true));
        assert!(!super::guided_reset(&token_a, None, false), "camera cut must clear pending dirty token");
    }
}

/// The report's line (diagnostics builds): what was counted since the last.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    if NGX.get().is_none()
        && !crate::fsr::ready(crate::ffx::Library::Amd)
        && !crate::fsr::ready(crate::ffx::Library::Ditto)
        && !crate::xess::ready()
    {
        return;
    }
    let per = |v: &AtomicU64| v.swap(0, Relaxed) as f64 / frames;
    let jitter = JITTER.lock().unwrap_or_else(|e| e.into_inner()).take();
    let jitter = jitter.map_or("none".to_owned(), |j| format!("x {:.3}..{:.3}, y {:.3}..{:.3}", j[0], j[1], j[2], j[3]));
    let s: Vec<u32> = SIZES.iter().map(|v| v.load(Relaxed)).collect();
    let pre = std::mem::take(&mut *PRE_EXPOSURES.lock().unwrap_or_else(|e| e.into_inner()));
    let mut fsr = crate::fsr::report(frames);
    if crate::xess::ready() {
        fsr = format!("{fsr}; {}", crate::xess::report(frames));
    }
    let mut rr = String::new();
    crate::rr::report_into(&mut rr);
    if !rr.is_empty() {
        rr.insert_str(0, "; ");
    }
    tracing::debug!(
        "  upscaler (LARP_UPSCALER) per frame: DLSS {:.2} evaluated, {:.2} failed, {:.2} resets, {:.2} dispatches \
         with nothing recorded (no host list or resource), {:.2} without an exposure texture, {:.2} with a reactive \
         mask left out (no host copy, or an out of date one), {:.2} with a scalar sanitized; {fsr}; queries {:.2} \
         phase counts, {:.2} jitters, {:.2} memory, {:.2} other; jitter passed {jitter}; {pre}; \
         last render {}x{}, output {}x{}; since the start {} DLSS features made, {} released, {} mode picks answered \
         with FidelityFX{rr}",
        per(&EVALUATED),
        per(&FAILED),
        per(&RESETS),
        per(&SKIPPED),
        per(&NO_EXPOSURE),
        per(&MISSING_REACTIVE),
        per(&SANITIZED_SCALARS),
        per(&QUERIES[0]),
        per(&QUERIES[1]),
        per(&QUERIES[2]),
        per(&QUERIES[3]),
        s[0],
        s[1],
        s[2],
        s[3],
        CREATED.load(Relaxed),
        RELEASED.load(Relaxed),
        FORCED.load(Relaxed),
    );
}
