//! What the title is told of a 5.1 output, so that it mixes 5.1 for it.
//!
//! The title's initializer of an output (`larp_game::hooks::SpatialAudioInit`)
//! takes two facts and picks a speaker layout from them:
//!
//! - the channels of the output's mix format (`IAudioClient::GetMixFormat`):
//!   2 is stereo, 6 is 5.1, 7 and more is 7.1.4;
//! - a headphones flag, which turns the 5.1 into stereo and changes nothing
//!   for 2 channels or for 7 and more.
//!
//! The title does not read that flag from the output it plays on. It looks at
//! every active output of the PC and sets the flag when any of them is a
//! headset or headphones. With one connected beside a 5.1 receiver, the
//! receiver gets stereo. [`tell`] clears the flag there.
//!
//! In 5.1 the title opens its surround pair as side left and right. Where
//! Windows' 5.1 has back speakers and no side ones, Windows plays each side
//! channel from the front and the back speaker at the same level. For such
//! an output the pair is opened as back left and right instead, each of
//! which has a speaker of its own: the mask of the stream
//! ([`activate_stream`]) and the type of the two objects ([`adding_object`]).
//! The title gives a type to all streams of the output at once, after it
//! opened them, so either all streams with a side pair get the back pair or
//! none does ([`Pair::for_stream`]).
//!
//! All else is left as the title has it: stereo and 7.1 outputs, headphones,
//! outputs of an unknown kind, and every output with spatial sound (Dolby
//! Atmos, Windows Sonic) on. `LARP_SURROUND=0` leaves all outputs alone.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use larp_loader::callhook::{self, Regs};
use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Media::Audio::{IMMDevice, ISpatialAudioClient, SpatialAudioObjectRenderStreamActivationParams};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{GUID, HRESULT, Interface};
use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};

use crate::spatial_fallback::headphones_flag_for_form_factor;

/// `SPEAKER_*` bits of Windows' 5.1 with back speakers: front left and right,
/// centre, low frequency, back left and right.
const SPEAKERS_5_1_BACK: u32 = 0x3F;

/// `AudioObjectType` bits.
const SIDE_LEFT: u32 = 0x20;
const SIDE_RIGHT: u32 = 0x40;
const BACK_LEFT: u32 = 0x80;
const BACK_RIGHT: u32 = 0x100;

/// An output as Windows describes it; `None` is unreadable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Output {
    /// `EndpointFormFactor`.
    pub form_factor: Option<u32>,
    /// Channels of the mix format.
    pub channels: Option<u16>,
    /// Speakers of the mix format, for an extensible format.
    pub speakers: Option<u32>,
}

/// What the title's initializer gets for an output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Told {
    /// Its headphones argument; the title reads the low byte alone.
    pub headphones: u32,
    /// Its side pair is opened as the back pair.
    pub back_pair: bool,
}

impl Told {
    /// The title's own argument and nothing else changed.
    pub(crate) fn as_asked(headphones: u32) -> Self {
        Self { headphones, back_pair: false }
    }
}

/// What to tell the title for `output`, where it asks with `headphones`.
/// `spatial_sound` says whether spatial sound is on for the output (`None`:
/// unknown) and is asked only for 5.1 speakers.
fn tell(on: bool, headphones: u32, output: Output, spatial_sound: impl FnOnce() -> Option<bool>) -> Told {
    let speakers = headphones_flag_for_form_factor(output.form_factor, 1) == 0;
    if !on || output.channels != Some(6) || !speakers || spatial_sound() != Some(false) {
        return Told::as_asked(headphones);
    }
    Told { headphones: headphones & !0xFF, back_pair: output.speakers == Some(SPEAKERS_5_1_BACK) }
}

/// Runs the title's initializer `open` with `told`; if that fails, once more
/// as the title asked. The answer, and what it was given for.
pub(crate) fn open_as_told(told: Told, headphones: u32, mut open: impl FnMut(u32) -> u32) -> (u32, Told) {
    PAIR.set(if told.back_pair { Pair::Wanted } else { Pair::Side });
    let ret = open(told.headphones);
    PAIR.set(Pair::Side);
    let asked = Told::as_asked(headphones);
    if ret & 0xFF != 0 || told == asked {
        return (ret, told);
    }
    tracing::warn!("audio: the title could not open its 5.1 sound for this output, opened as it asked instead");
    (open(headphones), asked)
}

/// `LARP_SURROUND`, read once.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::asked("LARP_SURROUND").unwrap_or(true))
}

/// What to tell the title for `device`, which it asks to open with
/// `headphones`. Logs a line when the output or the answer is another than
/// the last time.
///
/// # Safety
/// `device` is null or an `IMMDevice` that lives through the call.
pub(crate) unsafe fn told_for(device: *mut c_void, headphones: u32) -> Told {
    let asked = Told::as_asked(headphones);
    if !on() || device.is_null() {
        return asked;
    }
    // SAFETY: a live interface by contract; `ManuallyDrop` leaves its count alone.
    let device = ManuallyDrop::new(unsafe { IMMDevice::from_raw(device) });
    // SAFETY: a valid interface.
    let output = unsafe { crate::spatial_fallback::output_of(&device) };
    let mut client = None;
    let mut told = tell(true, headphones, output, || {
        // SAFETY: a valid interface, only asked.
        client = unsafe { device.Activate::<ISpatialAudioClient>(CLSCTX_ALL, None) }.ok();
        // SAFETY: as above.
        unsafe { client.as_ref()?.GetMaxDynamicObjectCount() }.ok().map(|objects| objects > 0)
    });
    if told.back_pair {
        // SAFETY: `client` is Windows' interface.
        told.back_pair = client.is_some_and(|client| unsafe { watch_streams(&client) });
    }
    log(output, headphones, told);
    told
}

fn log(output: Output, headphones: u32, told: Told) {
    static LAST: Mutex<Option<(Output, bool, bool, bool)>> = Mutex::new(None);
    let asked_headphones = headphones & 0xFF != 0;
    let told_headphones = told.headphones & 0xFF != 0;
    let now = Some((output, asked_headphones, told_headphones, told.back_pair));
    if std::mem::replace(&mut *LAST.lock().unwrap_or_else(|e| e.into_inner()), now) == now {
        return;
    }
    tracing::info!(
        form_factor = ?output.form_factor,
        channels = ?output.channels,
        speakers = %output.speakers.map_or_else(|| "unknown".to_owned(), |mask| format!("{mask:#x}")),
        title_said_headphones = asked_headphones,
        told_headphones,
        surround_on_back_speakers = told.back_pair,
        "audio: what the title is told of its output"
    );
}

/// The surround pair of the output this thread is opening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pair {
    /// As the title has it.
    Side,
    /// To be opened as the back pair; no stream with a side pair is open yet.
    Wanted,
    /// A stream is open with the back pair in place of its side pair: the
    /// objects have to follow.
    Back,
}

/// What to do with one stream of the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stream {
    /// Open it with the title's mask; the pair is this one once it is open.
    AsAsked(Pair),
    /// Open it with this mask; the pair is [`Pair::Back`] once it is open.
    Back(u32),
    /// It needs its side pair, and another stream has given it up.
    Refused,
}

impl Pair {
    /// What to do with a stream the title opens with `mask`.
    fn for_stream(self, mask: u32) -> Stream {
        match (self, back_mask(mask)) {
            (Pair::Side, _) => Stream::AsAsked(Pair::Side),
            (Pair::Wanted | Pair::Back, Some(back)) => Stream::Back(back),
            // Neither of the two objects is for this stream.
            (_, None) if mask & (SIDE_LEFT | SIDE_RIGHT) == 0 => Stream::AsAsked(self),
            (Pair::Wanted, None) => Stream::AsAsked(Pair::Side),
            (Pair::Back, None) => Stream::Refused,
        }
    }
}

thread_local! {
    static PAIR: Cell<Pair> = const { Cell::new(Pair::Side) };
}

/// The title's hook for the objects is in place ([`install`]).
static OBJECTS_FOLLOW: AtomicBool = AtomicBool::new(false);

/// Hooks the title's function that adds an object of a type to an output's
/// stream, which only its initializer calls. Not with `LARP_SURROUND=0`.
///
/// # Safety
/// As [`crate::spatial_fallback::install`].
pub(crate) unsafe fn install(base: usize, add_object: &larp_game::hooks::Function) {
    if !on() {
        return;
    }
    // SAFETY: the caller's image, whose table says these are whole
    // instructions without a relative operand.
    match unsafe { callhook::hook_entry(base + add_object.rva, add_object.entry, adding_object) } {
        Ok(()) => OBJECTS_FOLLOW.store(true, Ordering::Release),
        Err(e) => tracing::warn!("hook: 5.1 surround stays on the side channels: {e:#}"),
    }
}

/// Entered at the title's `add_object(output, type, positions)`.
unsafe extern "C" fn adding_object(regs: *mut Regs) {
    if PAIR.get() == Pair::Back {
        // SAFETY: the thunk's saved registers.
        let kind = unsafe { &mut (*regs).rdx };
        *kind = u64::from(back_object(*kind as u32));
    }
}

/// The object of the back pair for one of the side pair.
fn back_object(kind: u32) -> u32 {
    match kind {
        SIDE_LEFT => BACK_LEFT,
        SIDE_RIGHT => BACK_RIGHT,
        other => other,
    }
}

/// A stream's mask with the back pair in place of the side pair, for a mask
/// that has the side pair alone.
fn back_mask(mask: u32) -> Option<u32> {
    let (side, back) = (SIDE_LEFT | SIDE_RIGHT, BACK_LEFT | BACK_RIGHT);
    (mask & (side | back) == side).then_some(mask & !side | back)
}

type ActivateStream =
    unsafe extern "system" fn(*mut c_void, *const PROPVARIANT, *const GUID, *mut *mut c_void) -> HRESULT;

/// Windows' `ISpatialAudioClient::ActivateSpatialAudioStream`.
static ACTIVATE_STREAM: AtomicUsize = AtomicUsize::new(0);

/// Puts [`activate_stream`] in the table all clients of `client`'s kind
/// share, and leaves it there. False: the stream cannot be changed.
///
/// # Safety
/// `client` is Windows' interface.
unsafe fn watch_streams(client: &ISpatialAudioClient) -> bool {
    if !OBJECTS_FOLLOW.load(Ordering::Acquire) {
        return false;
    }
    let table = client.as_raw().cast::<*mut <ISpatialAudioClient as Interface>::Vtable>();
    // SAFETY: an interface starts with the pointer to its table, which Windows
    // keeps while the interface lives.
    let watched = unsafe {
        let slot = &raw mut (**table).ActivateSpatialAudioStream;
        take_slot(slot.cast(), activate_stream as *const () as usize, &ACTIVATE_STREAM)
    };
    if !watched {
        tracing::warn!("audio: 5.1 surround stays on the side channels, the audio interface could not be changed");
    }
    watched
}

/// Writes `ours` to `slot` and what was there to `original`. True also when
/// `ours` is there already; false, with nothing written, when `original`
/// holds another function or the slot cannot be written.
///
/// # Safety
/// `slot` is an aligned, readable place of a function pointer of `ours`'
/// signature.
unsafe fn take_slot(slot: *mut usize, ours: usize, original: &AtomicUsize) -> bool {
    static TAKING: Mutex<()> = Mutex::new(());
    let _one = TAKING.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: the caller's place.
    let now = unsafe { slot.read_volatile() };
    if now == ours {
        return true;
    }
    let known = original.load(Ordering::Acquire);
    if known != 0 && known != now {
        return false;
    }
    let mut old = 0;
    // SAFETY: the caller's place; its protection is given back below.
    if unsafe { VirtualProtect(slot.cast(), size_of::<usize>(), PAGE_READWRITE, &mut old) } == 0 {
        return false;
    }
    original.store(now, Ordering::Release);
    // SAFETY: writable now; an aligned word is written at once.
    unsafe {
        slot.write_volatile(ours);
        VirtualProtect(slot.cast(), size_of::<usize>(), old, &mut old);
    }
    true
}

/// In place of `ISpatialAudioClient::ActivateSpatialAudioStream`. Only a call
/// from the title's initializer for an output with [`Told::back_pair`] is
/// changed.
unsafe extern "system" fn activate_stream(
    this: *mut c_void,
    params: *const PROPVARIANT,
    iid: *const GUID,
    stream: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: set before this function could be called, of this signature.
    let windows: ActivateStream = unsafe { std::mem::transmute(ACTIVATE_STREAM.load(Ordering::Acquire)) };
    // SAFETY: the caller's arguments.
    unsafe { activate_with(windows, this, params, iid, stream) }
}

/// [`activate_stream`] with `windows` as Windows' function. The title's
/// parameters are as they were when this returns, whatever the answer.
///
/// # Safety
/// The arguments are as `windows` needs them, and unless this thread's
/// [`PAIR`] is [`Pair::Side`], the parameters are the title's own, on its
/// stack.
unsafe fn activate_with(
    windows: ActivateStream,
    this: *mut c_void,
    params: *const PROPVARIANT,
    iid: *const GUID,
    stream: *mut *mut c_void,
) -> HRESULT {
    let pair = PAIR.get();
    // SAFETY: by contract.
    let place = if pair == Pair::Side { None } else { unsafe { mask_place(params) } };
    let Some(place) = place else {
        // SAFETY: Windows' function with the caller's arguments.
        return unsafe { windows(this, params, iid, stream) };
    };
    // SAFETY: a place in the title's parameters.
    let asked = unsafe { place.read_unaligned() };
    let (mask, opened) = match pair.for_stream(asked) {
        Stream::AsAsked(pair) => (asked, pair),
        Stream::Back(mask) => (mask, Pair::Back),
        Stream::Refused => {
            // The initializer fails and runs again as the title asked
            // ([`open_as_told`]).
            if !stream.is_null() {
                // SAFETY: the caller's place for the stream.
                unsafe { stream.write(std::ptr::null_mut()) };
            }
            return E_INVALIDARG;
        }
    };
    // SAFETY: the place as above, Windows' function with the caller's
    // arguments. Windows only reads the parameters, and only in the call.
    let answer = unsafe {
        place.write_unaligned(mask);
        let answer = windows(this, params, iid, stream);
        place.write_unaligned(asked);
        answer
    };
    if answer.is_ok() {
        PAIR.set(opened);
    }
    answer
}

/// The place of the mask of static objects in a stream's parameters.
///
/// # Safety
/// `params` is null or a `PROPVARIANT` whose blob, if it is one, is readable.
unsafe fn mask_place(params: *const PROPVARIANT) -> Option<*mut u32> {
    // SAFETY: by contract.
    let inner = unsafe { &params.as_ref()?.Anonymous.Anonymous };
    if inner.vt != VT_BLOB {
        return None;
    }
    // SAFETY: the type says it is a blob.
    let blob = unsafe { inner.Anonymous.blob };
    let at = std::mem::offset_of!(SpatialAudioObjectRenderStreamActivationParams, StaticObjectTypeMask);
    if blob.pBlobData.is_null() || (blob.cbSize as usize) < at + size_of::<u32>() {
        return None;
    }
    // SAFETY: inside the blob.
    Some(unsafe { blob.pBlobData.add(at) }.cast())
}

#[cfg(test)]
mod tests {
    use windows::Win32::Media::Audio::AudioObjectType;

    use super::*;

    const HDMI: Option<u32> = Some(9);
    const SPEAKERS: Option<u32> = Some(1);
    const HEADPHONES: Option<u32> = Some(3);
    const HEADSET: Option<u32> = Some(5);
    const SIDE_5_1: u32 = 0x60F;

    fn output(form_factor: Option<u32>, channels: u16, speakers: u32) -> Output {
        Output { form_factor, channels: Some(channels), speakers: Some(speakers) }
    }

    fn told(headphones: u32, output: Output, spatial: bool) -> Told {
        tell(true, headphones, output, || Some(spatial))
    }

    #[test]
    fn speakers_5_1_are_no_headphones() {
        for form in [SPEAKERS, Some(2), Some(7), Some(8), HDMI] {
            assert_eq!(told(1, output(form, 6, SIDE_5_1), false), Told::as_asked(0));
            assert_eq!(told(0, output(form, 6, SIDE_5_1), false), Told::as_asked(0));
        }
        // The title fills the low byte alone.
        assert_eq!(told(0xDBA4_1A01, output(HDMI, 6, SIDE_5_1), false).headphones & 0xFF, 0);
    }

    #[test]
    fn surround_goes_to_the_back_speakers_where_there_are_no_side_ones() {
        assert_eq!(told(1, output(HDMI, 6, 0x3F), false), Told { headphones: 0, back_pair: true });
        assert_eq!(told(0, output(HDMI, 6, 0x3F), false), Told { headphones: 0, back_pair: true });
        assert!(!told(1, output(HDMI, 6, SIDE_5_1), false).back_pair);
        let unknown = Output { form_factor: HDMI, channels: Some(6), speakers: None };
        assert_eq!(told(1, unknown, false), Told::as_asked(0));
    }

    #[test]
    fn stereo_and_7_1_stay_as_the_title_asked() {
        for form in [SPEAKERS, HDMI, HEADPHONES, HEADSET, Some(10), None] {
            for headphones in [0, 1, 0xDBA4_1A01] {
                for (channels, speakers) in [(1, 0x4), (2, 0x3), (4, 0x33), (8, 0x63F)] {
                    let asked = Told::as_asked(headphones);
                    assert_eq!(told(headphones, output(form, channels, speakers), false), asked);
                    assert_eq!(told(headphones, output(form, channels, speakers), true), asked);
                }
            }
        }
    }

    #[test]
    fn headphones_and_unknown_outputs_stay_as_the_title_asked() {
        // Handset, remote and unknown kinds, and one that cannot be read.
        for form in [HEADPHONES, HEADSET, Some(6), Some(0), Some(10), None] {
            for headphones in [0, 1] {
                assert_eq!(told(headphones, output(form, 6, 0x3F), false), Told::as_asked(headphones));
            }
        }
        let unreadable = Output { form_factor: HDMI, channels: None, speakers: None };
        assert_eq!(told(1, unreadable, false), Told::as_asked(1));
    }

    #[test]
    fn spatial_sound_stays_as_the_title_asked() {
        assert_eq!(told(1, output(HEADSET, 2, 0x3), true), Told::as_asked(1));
        assert_eq!(told(1, output(HDMI, 6, 0x3F), true), Told::as_asked(1));
        assert_eq!(tell(true, 1, output(HDMI, 6, 0x3F), || None), Told::as_asked(1));
        // Not even asked for where nothing would change.
        tell(true, 1, output(HEADSET, 2, 0x3), || panic!("asked"));
    }

    #[test]
    fn off_changes_nothing_and_asks_nothing() {
        for headphones in [0, 1] {
            let told = tell(false, headphones, output(HDMI, 6, 0x3F), || panic!("asked"));
            assert_eq!(told, Told::as_asked(headphones));
        }
    }

    #[test]
    fn a_stream_that_does_not_open_is_opened_as_the_title_asked() {
        let changed = Told { headphones: 0, back_pair: true };
        let mut calls = Vec::new();
        let answer = open_as_told(changed, 1, |headphones| {
            calls.push((headphones, PAIR.get()));
            u32::from(calls.len() == 2)
        });
        assert_eq!(answer, (1, Told::as_asked(1)));
        assert_eq!(calls, [(0, Pair::Wanted), (1, Pair::Side)]);

        let mut calls = 0;
        let mut open = |_| {
            calls += 1;
            0x100
        };
        assert_eq!(open_as_told(Told::as_asked(1), 1, &mut open), (0x100, Told::as_asked(1)));
        assert_eq!(calls, 1, "nothing was changed, so there is nothing to take back");
        assert_eq!(open_as_told(changed, 1, |_| 1), (1, changed));
        assert_eq!(PAIR.get(), Pair::Side);
    }

    #[test]
    fn the_back_pair_replaces_the_side_pair_and_nothing_else() {
        // The title's 5.1; then its stereo, 5.1 opened with the back pair, and 7.1.4.
        assert_eq!(back_mask(0x7E), Some(0x19E));
        for mask in [0x6, 0x19E, 0x1FFE] {
            assert_eq!(back_mask(mask), None);
        }
        // Six objects before and after, each once: the centre and the low
        // frequency channel are not touched.
        let title = [0x2, 0x4, SIDE_LEFT, SIDE_RIGHT, 0x8, 0x10];
        let opened = title.map(back_object);
        assert_eq!(opened, [0x2, 0x4, BACK_LEFT, BACK_RIGHT, 0x8, 0x10]);
        assert_eq!(opened.iter().fold(0, |mask, kind| mask | kind), 0x19E);
    }

    #[test]
    fn a_slot_is_taken_once_and_never_from_a_stranger() {
        let original = AtomicUsize::new(0);
        let mut slot = 7usize;
        // SAFETY: a place of this test.
        unsafe {
            assert!(take_slot(&mut slot, 1, &original));
            assert_eq!((slot, original.load(Ordering::Relaxed)), (1, 7));
            assert!(take_slot(&mut slot, 1, &original));
            assert_eq!((slot, original.load(Ordering::Relaxed)), (1, 7));
            let mut other = 8usize;
            assert!(!take_slot(&mut other, 1, &original));
            assert_eq!((other, original.load(Ordering::Relaxed)), (8, 7));
        }
    }

    /// The title's masks: 5.1, stereo, 7.1.4.
    const TITLE_5_1: u32 = 0x7E;
    const TITLE_STEREO: u32 = 0x6;
    const TITLE_7_1_4: u32 = 0x1FFE;

    /// A `PROPVARIANT` with a blob.
    #[repr(C)]
    struct Blob {
        kind: u16,
        reserved: [u16; 3],
        size: u32,
        data: *mut c_void,
    }
    const _: () = assert!(size_of::<Blob>() == size_of::<PROPVARIANT>());

    impl Blob {
        fn of(params: &mut SpatialAudioObjectRenderStreamActivationParams) -> Self {
            Self { kind: VT_BLOB.0, reserved: [0; 3], size: size_of_val(params) as u32, data: (&raw mut *params).cast() }
        }
    }

    thread_local! {
        /// The masks the stand-in for Windows was called with.
        static SEEN: Cell<Vec<u32>> = const { Cell::new(Vec::new()) };
    }

    /// A stand-in for Windows' function: `this` null is a stream that does
    /// not open.
    unsafe extern "system" fn stand_in(
        this: *mut c_void,
        params: *const PROPVARIANT,
        _: *const GUID,
        _: *mut *mut c_void,
    ) -> HRESULT {
        // SAFETY: the parameters of `activate`.
        let mask = unsafe { mask_place(params).unwrap().read_unaligned() };
        let mut seen = SEEN.take();
        seen.push(mask);
        SEEN.set(seen);
        if this.is_null() { E_INVALIDARG } else { HRESULT(0) }
    }

    /// Opens a stream with `mask` through the hook: whether it opened, and
    /// the mask in the title's parameters afterwards.
    fn activate(mask: u32, opens: bool) -> (bool, u32) {
        let mut params = SpatialAudioObjectRenderStreamActivationParams {
            StaticObjectTypeMask: AudioObjectType(mask as i32),
            ..Default::default()
        };
        let blob = Blob::of(&mut params);
        let this = std::ptr::without_provenance_mut(usize::from(opens));
        let mut stream = std::ptr::null_mut();
        // SAFETY: parameters of this test, and a stand-in that reads only them.
        let answer =
            unsafe { activate_with(stand_in, this, (&raw const blob).cast(), &GUID::zeroed(), &mut stream) };
        // SAFETY: a field of `params`, which may be packed.
        let after = unsafe { (&raw const params.StaticObjectTypeMask).read_unaligned() };
        (answer.is_ok(), after.0 as u32)
    }

    #[test]
    fn a_stream_that_fails_leaves_the_title_s_mask_and_the_pair_alone() {
        PAIR.set(Pair::Wanted);
        assert_eq!(activate(TITLE_5_1, false), (false, TITLE_5_1));
        assert_eq!(PAIR.get(), Pair::Wanted, "no stream is open with the back pair");
        // One that opens gives the title its own mask back too.
        assert_eq!(activate(TITLE_5_1, true), (true, TITLE_5_1));
        assert_eq!(PAIR.get(), Pair::Back);
        // A later one that fails does not take the pair from the open one.
        assert_eq!(activate(TITLE_5_1, false), (false, TITLE_5_1));
        assert_eq!(PAIR.replace(Pair::Side), Pair::Back);
        assert_eq!(SEEN.take(), [0x19E; 3]);
        // Outside the initializer nothing is changed.
        assert_eq!(activate(TITLE_5_1, true), (true, TITLE_5_1));
        assert_eq!((SEEN.take(), PAIR.get()), (vec![TITLE_5_1], Pair::Side));
    }

    #[test]
    fn each_stream_of_an_output_agrees_with_the_ones_before_it() {
        // The masks the title opens in one run of its initializer; what
        // Windows gets, and the pair the objects are for.
        let open = |masks: &[u32]| {
            PAIR.set(Pair::Wanted);
            let opened = masks.iter().all(|&mask| activate(mask, true) == (true, mask));
            (opened, SEEN.take(), PAIR.replace(Pair::Side))
        };
        assert_eq!(open(&[TITLE_5_1, TITLE_5_1]), (true, vec![0x19E, 0x19E], Pair::Back));
        // A stream without surround takes neither pair and changes nothing.
        assert_eq!(open(&[TITLE_5_1, TITLE_STEREO]), (true, vec![0x19E, TITLE_STEREO], Pair::Back));
        assert_eq!(open(&[TITLE_STEREO, TITLE_5_1]), (true, vec![TITLE_STEREO, 0x19E], Pair::Back));
        // One that has both pairs needs its side pair: the next keeps its own.
        assert_eq!(open(&[TITLE_7_1_4, TITLE_5_1]), (true, vec![TITLE_7_1_4, TITLE_5_1], Pair::Side));
        // The other way round no type is right for both: it does not open.
        assert_eq!(open(&[TITLE_5_1, TITLE_7_1_4]), (false, vec![0x19E], Pair::Back));

        // So the initializer runs again, as the title asked.
        let told = Told { headphones: 0, back_pair: true };
        let answer = open_as_told(told, 1, |_| {
            u32::from([TITLE_5_1, TITLE_7_1_4].iter().all(|&mask| activate(mask, true).0))
        });
        assert_eq!(answer, (1, Told::as_asked(1)));
        assert_eq!(SEEN.take(), [0x19E, TITLE_5_1, TITLE_7_1_4]);
    }

    /// Opens a 5.1 stream on the PC's own output through the hook, as the
    /// title does, and its six objects. It plays nothing.
    #[test]
    #[ignore = "needs an audio output"]
    fn windows_opens_the_stream_with_the_back_pair() {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::Media::Audio::*;
        use windows::Win32::System::Com::*;

        // SAFETY: Windows' interfaces used as documented, on this thread.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let device = all.GetDefaultAudioEndpoint(eRender, eConsole).unwrap();
            let client: ISpatialAudioClient = device.Activate(CLSCTX_ALL, None).unwrap();
            let format = client.GetSupportedAudioObjectFormatEnumerator().unwrap().GetFormat(0).unwrap();
            OBJECTS_FOLLOW.store(true, Ordering::Release);
            assert!(watch_streams(&client));
            let event = windows_sys::Win32::System::Threading::CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
            let mut params = SpatialAudioObjectRenderStreamActivationParams {
                ObjectFormat: format,
                StaticObjectTypeMask: AudioObjectType(0x7E),
                Category: AudioCategory_GameEffects,
                EventHandle: HANDLE(event),
                ..Default::default()
            };
            let blob = Blob::of(&mut params);
            PAIR.set(Pair::Wanted);
            let stream = client.ActivateSpatialAudioStream::<ISpatialAudioObjectRenderStream>((&raw const blob).cast());
            let pair = PAIR.replace(Pair::Side);
            let stream = stream.unwrap();
            assert_eq!(pair, Pair::Back);
            let mask = (&raw const params.StaticObjectTypeMask).read_unaligned();
            assert_eq!(mask, AudioObjectType(0x7E), "the title's parameters are its own again");
            for kind in [0x2, 0x4, SIDE_LEFT, SIDE_RIGHT, 0x8, 0x10].map(back_object) {
                stream.ActivateSpatialAudioObject(AudioObjectType(kind as i32)).unwrap();
            }
            assert!(stream.ActivateSpatialAudioObject(AudioObjectType(SIDE_LEFT as i32)).is_err());
            drop(stream);
            CloseHandle(HANDLE(event)).unwrap();
        }
    }
}
