//! The console's audio DSP (`chad.dll`): streams that convolve blocks of
//! float samples with an impulse response (reverb), or run other block
//! transforms, on a coprocessor.
//!
//! A title connects once with a memory block for the DSP, activates
//! streams, and submits one command per block (gains, an input and an
//! output buffer). Activation hands back a status block whose second word is
//! the ticket of the last completed command and whose fourth is its result;
//! the title checks it one block later and treats a late command as an
//! overrun. Commands complete when submitted here.
//!
//! Mono 1024-sample convolution streams are computed on the CPU using
//! partitioned frequency-domain convolution ([`convolution`]) with a 1024-point
//! real-to-complex and complex-to-real FFT ([`fft`]). Unsupported stream kinds,
//! channel counts, or block sizes output silence.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock};
use std::time::Duration;

mod convolution;
mod fft;

use convolution::ConvolutionState;

use super::apu::workers::{Pool, Workers};
use super::xasync::E_INVALIDARG;
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleModule, hle_export};

const E_FAIL: HRESULT = 0x8000_4005_u32 as i32;
const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;

const CONVOLUTION: u32 = 1;
/// Option bits that need a stereo stream, and one convolution refuses.
const STEREO_OPTIONS: u32 = 2 | 8;
const NOT_FOR_CONVOLUTION: u32 = 4;

const BLOCK_SIZE: usize = 1024;

/// Whether the CPU convolution reverb is enabled. Read once so the audio
/// command path does not query the process environment for every block.
/// On unless an off word turns it off ([`larp_core::switch::asked`]).
fn reverb_enabled_value(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_DSP_REVERB", value).unwrap_or(true)
}

fn reverb_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let enabled = reverb_enabled_value(std::env::var_os("LARP_DSP_REVERB").as_deref());
        if !enabled {
            tracing::info!("audio DSP: CPU convolution reverb disabled; passing dry input through");
        }
        enabled
    })
}

/// Dry bypass for a convolution stream, preserving the DSP command's gain ramp.
fn dry_passthrough(input: &[f32], output: &mut [f32], gains: [f32; 2]) {
    let gain_step = (gains[1] - gains[0]) / (BLOCK_SIZE as f32);
    for i in 0..BLOCK_SIZE {
        output[i] = input[i] * (gains[0] + gain_step * i as f32);
    }
}

pub struct Dsp {
    max_streams: u32,
    active: Arc<AtomicU32>,
    /// Handle shells stay allocated until disconnect so a stale stream pointer
    /// cannot be recycled into a different live stream.
    handles: Mutex<Vec<Arc<StreamHandle>>>,
}

/// Opaque title-owned handle. The title passes this pointer back to the DSP
/// exports; it never dereferences it. Its small shell outlives its stream.
pub struct StreamHandle {
    active: Arc<AtomicU32>,
    live: AtomicBool,
    stream: Mutex<Option<Arc<Stream>>>,
}

struct Stream {
    frames: u32,
    channels: u32,
    status: Box<UnsafeCell<Status>>,
    id: u32,
    asynchronous: bool,
    blocks: Blocks,
    convolution: Mutex<Option<ConvolutionState>>,
}

// SAFETY: `status` submissions serialize under the handle slot (`submitted`)
// and sequentially per stream worker (`result`/`completed` before `fence(Release)`).
// `Stream` outlives all queued jobs via `Arc<Stream>` and `blocks.drain()`.
unsafe impl Sync for Stream {}

const MAX_IN_FLIGHT: u32 = 2;
static LATE: AtomicU64 = AtomicU64::new(0);
static FULL: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Blocks {
    state: Mutex<BlockState>,
    completed: Condvar,
}

#[derive(Default)]
struct BlockState {
    in_flight: u32,
    waiters: u32,
    spare: Option<Vec<f32>>,
}

impl Blocks {
    fn reserve(&self, copy: bool, ticket: u32) -> Option<Vec<f32>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let full = state.in_flight >= MAX_IN_FLIGHT;
        if full {
            state.waiters += 1;
            state = self
                .completed
                .wait_while(state, |s| s.in_flight >= MAX_IN_FLIGHT)
                .unwrap_or_else(|e| e.into_inner());
            state.waiters -= 1;
        }
        let late = state.in_flight != 0;
        state.in_flight += 1;
        let input = copy.then(|| state.spare.take().unwrap_or_default());
        drop(state);
        if full && FULL.fetch_add(1, Ordering::Relaxed) == 0 {
            tracing::warn!(
                "audio DSP: a block waited for room, {MAX_IN_FLIGHT} of its stream's blocks still in flight (said once)"
            );
        }
        if late && LATE.fetch_add(1, Ordering::Relaxed) < 5 {
            tracing::debug!(
                ticket,
                "audio DSP: block reserved while previous block still running"
            );
        }
        input
    }

    fn complete(&self, input: Option<Vec<f32>>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.spare.is_none() {
            state.spare = input;
        }
        state.in_flight -= 1;
        if state.waiters != 0 {
            self.completed.notify_all();
        }
    }

    fn drain(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.in_flight == 0 {
            return;
        }
        state.waiters += 1;
        let (mut state, timeout) = self
            .completed
            .wait_timeout_while(state, Duration::from_secs(5), |s| s.in_flight != 0)
            .unwrap_or_else(|e| e.into_inner());
        if timeout.timed_out() {
            let left = state.in_flight;
            drop(state);
            tracing::error!(
                left,
                "audio DSP: deactivate still waiting after 5 s for worker threads to drain"
            );
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state = self
                .completed
                .wait_while(guard, |s| s.in_flight != 0)
                .unwrap_or_else(|e| e.into_inner());
        }
        state.waiters -= 1;
    }
}

pub(crate) fn wait_until_none(
    count: &AtomicU32, what: &str,
    #[cfg(test)] mut on_wait: impl FnMut(),
) {
    let since = std::time::Instant::now();
    let mut said = false;
    while count.load(Ordering::Acquire) != 0 {
        #[cfg(test)]
        on_wait();
        if !said && since.elapsed() > Duration::from_secs(5) {
            said = true;
            tracing::error!(
                what,
                left = count.load(Ordering::Relaxed),
                "audio: still waiting after 5 s for worker threads to drain"
            );
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

struct Job {
    stream: Arc<Stream>,
    input: Option<Vec<f32>>,
    title_input: *const f32,
    gains: [f32; 2],
    output: *mut f32,
    ticket: u32,
}

// SAFETY: `Arc<Stream>` keeps the stream and `Status` alive until all jobs finish,
// and `output` is the title's block buffer for this job.
unsafe impl Send for Job {}

fn workers() -> &'static Workers<Job> {
    static WORKERS: OnceLock<Workers<Job>> = OnceLock::new();
    WORKERS.get_or_init(|| Workers::new(Pool::Dsp, run_dsp))
}

/// Only live handles are registered. Retired shells stay in their owning Dsp's
/// handle vector, while this table stays bounded by the number of live streams.
#[derive(Default)]
struct Registry {
    active: HashMap<usize, LiveHandle>,
}

struct LiveHandle {
    owner: usize,
    shell: Arc<StreamHandle>,
}

static LIVE: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

fn register(dsp: &Dsp, shell: &Arc<StreamHandle>) -> bool {
    let address = Arc::as_ptr(shell) as usize;
    let owner = dsp as *const Dsp as usize;
    let mut registry = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    if let std::collections::hash_map::Entry::Vacant(entry) = registry.active.entry(address) {
        entry.insert(LiveHandle { owner, shell: Arc::clone(shell) });
        true
    } else {
        false
    }
}

/// A call can be suspended between entering the export and acquiring its
/// admission lock. Pin the actual registered shell, then drop LIVE before
/// any wait, including backpressure or a concurrent drain.
fn live_handle(raw: *mut StreamHandle) -> Option<Arc<StreamHandle>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner()).active
        .get(&(raw as usize)).map(|entry| Arc::clone(&entry.shell))
}

/// Removes one live handle before touching its slot. Disconnect may win the
/// slot lock after registration is removed; in that case its drain is already
/// complete when this call finds the slot empty. An Arc retains the shell
/// independently of the connection and registry until this export returns.
fn retire(raw: *mut StreamHandle) -> bool {
    retire_with(raw, || {})
}

fn retire_with(raw: *mut StreamHandle, pinned: impl FnOnce()) -> bool {
    let handle = {
        let mut registry = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = registry.active.remove(&(raw as usize)) else { return false; };
        entry.shell.live.store(false, Ordering::Release);
        entry.shell
    };
    pinned();
    let stream = {
        let mut slot = handle.stream.lock().unwrap_or_else(|e| e.into_inner());
        let stream = slot.take();
        if let Some(stream) = &stream {
            stream.blocks.drain();
            handle.active.fetch_sub(1, Ordering::AcqRel);
        }
        stream
    };
    // Heavy buffers are dropped after releasing the slot.
    drop(stream);
    true
}

/// What activation describes.
#[repr(C, packed)]
pub struct StreamDesc {
    kind: u32,
    options: u32,
    frames: u32,
    channels: u32,
    ir_floats: u32,
    ir: *const f32,
}

/// The status block a stream's owner polls.
#[repr(C)]
pub struct Status {
    submitted: u32,
    completed: u32,
    reserved: u32,
    result: HRESULT,
}

/// One block of work.
#[repr(C)]
pub struct Command {
    gains: [f32; 2],
    input: *const f32,
    output: *mut f32,
    reserved: u64,
}

pub extern "system" fn XDspConnectWithMaximumStreamLimit(
    base: *mut c_void,
    base_length: u32,
    ir_seconds: u32,
    max_streams: u32,
    max_channels: u32,
    out: *mut *mut Dsp,
) -> HRESULT {
    if base.is_null()
        || !(0x1_0000..=0x1F40_0000).contains(&base_length)
        || ir_seconds > 0x80
        || max_streams > 0x100
        || max_channels > 2
    {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return E_POINTER;
    }
    tracing::debug!(
        base_length,
        ir_seconds,
        max_streams,
        max_channels,
        "audio DSP: connected"
    );
    let dsp = Box::new(Dsp {
        max_streams,
        active: Arc::new(AtomicU32::new(0)),
        handles: Mutex::new(Vec::new()),
    });
    // SAFETY: checked non-null.
    unsafe { out.write(Box::into_raw(dsp)) };
    S_OK
}

pub extern "system" fn XDspDisconnect(dsp: *mut Dsp) -> HRESULT {
    disconnect_with(dsp, || {})
}

fn disconnect_with(dsp: *mut Dsp, mut before_slot: impl FnMut()) -> HRESULT {
    if dsp.is_null() {
        return E_INVALIDARG;
    }
    let dsp_key = dsp as usize;
    {
        // SAFETY: a live connection from XDspConnectWithMaximumStreamLimit.
        let dsp_ref = unsafe { &*dsp };
        {
            let mut registry = LIVE.lock().unwrap_or_else(|e| e.into_inner());
            registry.active.retain(|_, entry| {
                if entry.owner == dsp_key {
                    entry.shell.live.store(false, Ordering::Release);
                    false
                } else { true }
            });
        }
        let handles = dsp_ref.handles.lock().unwrap_or_else(|e| e.into_inner());
        for handle in handles.iter() {
            handle.live.store(false, Ordering::Release);
            before_slot();
            let mut slot = handle.stream.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(stream) = slot.take() {
                stream.blocks.drain();
                handle.active.fetch_sub(1, Ordering::AcqRel);
                drop(stream);
            }
        }
        debug_assert_eq!(dsp_ref.active.load(Ordering::Acquire), 0);
    }
    // SAFETY: made by XDspConnectWithMaximumStreamLimit; disconnected once.
    drop(unsafe { Box::from_raw(dsp) });
    S_OK
}

fn valid(desc: &StreamDesc) -> bool {
    let (kind, options, frames, channels) = (desc.kind, desc.options, desc.frames, desc.channels);
    let shape = if kind == CONVOLUTION {
        (1..=2).contains(&channels)
            && matches!(frames, 0x200 | 0x400)
            && options & NOT_FOR_CONVOLUTION == 0
    } else {
        channels == 1 && matches!(frames, 0x200 | 0x400 | 0x800)
    };
    shape && (options & STEREO_OPTIONS == 0 || channels == 2)
}

pub extern "system" fn XDspActivate(
    dsp: *mut Dsp,
    desc: *const StreamDesc,
    status: *mut *const Status,
    stream: *mut *mut StreamHandle,
) -> HRESULT {
    if status.is_null() || stream.is_null() {
        return E_POINTER;
    }
    if dsp.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the title passes its description and connection.
    let (dsp, desc) = unsafe { (&*dsp, &*desc) };
    if !valid(desc) {
        return E_INVALIDARG;
    }
    let (kind, options, frames, channels) = (desc.kind, desc.options, desc.frames, desc.channels);
    tracing::trace!(kind, options, frames, channels, "audio DSP stream: activated");

    // Reserve the live slot before allocating the impulse response and FFT state.
    if dsp
        .active
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |active| {
            (active < dsp.max_streams).then_some(active + 1)
        })
        .is_err()
    {
        return E_OUTOFMEMORY;
    }

    static IDS: AtomicU32 = AtomicU32::new(0);
    let conv = ConvolutionState::from_desc(desc);
    let async_mode = conv.is_some() && super::apu::asynchronous();
    let new = Arc::new(Stream {
        frames: desc.frames,
        channels: desc.channels,
        status: Box::new(UnsafeCell::new(Status {
            submitted: 0,
            completed: 0,
            reserved: 0,
            result: S_OK,
        })),
        id: IDS.fetch_add(1, Ordering::Relaxed),
        asynchronous: async_mode,
        blocks: Blocks::default(),
        convolution: Mutex::new(conv),
    });
    let status_ptr = new.status.get().cast_const();
    let handle = Arc::new(StreamHandle {
        active: Arc::clone(&dsp.active),
        live: AtomicBool::new(true),
        stream: Mutex::new(Some(new)),
    });
    let raw = Arc::as_ptr(&handle).cast_mut();
    if !register(dsp, &handle) {
        dsp.active.fetch_sub(1, Ordering::AcqRel);
        return E_OUTOFMEMORY;
    }
    dsp.handles.lock().unwrap_or_else(|e| e.into_inner()).push(handle);
    // SAFETY: both out pointers were checked; the status allocation and handle
    // shell are stable while registered/owned (or pinned by an admitted call).
    unsafe {
        status.write(status_ptr);
        stream.write(raw);
    }
    S_OK
}

pub extern "system" fn XDspDeactivate(stream: *mut StreamHandle) -> HRESULT {
    if stream.is_null() {
        return E_INVALIDARG;
    }
    if !retire(stream) {
        return E_INVALIDARG;
    }
    S_OK
}

/// Submits one block: mono 1024-sample convolution runs asynchronously on
/// high-priority DSP workers (`LARP_AUDIO_ASYNC`, default off) off the title's
/// mixer thread; other modes write silence cleanly.
pub extern "system" fn XDspSubmitCommand(
    stream: *mut StreamHandle,
    command: *const Command,
    ticket: *mut u32,
) -> HRESULT {
    submit_command(stream, command, ticket, || {}, |id, job| workers().send(id, job))
}

fn submit_command(
    stream: *mut StreamHandle,
    command: *const Command,
    ticket: *mut u32,
    admitted: impl FnOnce(),
    dispatch: impl FnOnce(usize, Job) -> Result<(), Job>,
) -> HRESULT {
    submit_pinned_command(stream, command, ticket, || {}, admitted, dispatch)
}

fn submit_pinned_command(
    stream: *mut StreamHandle,
    command: *const Command,
    ticket: *mut u32,
    pinned: impl FnOnce(),
    admitted: impl FnOnce(),
    dispatch: impl FnOnce(usize, Job) -> Result<(), Job>,
) -> HRESULT {
    if stream.is_null() || command.is_null() {
        return E_INVALIDARG;
    }
    // Never dereference a raw shell received from the title. Pin it while
    // it is registered, even if Disconnect removes it before admission.
    let Some(handle) = live_handle(stream) else { return E_INVALIDARG; };
    pinned();
    // Admission, ticket numbering, and FIFO send share the same lock as
    // close. A full stream waits here; workers never take the handle lock.
    let slot = handle.stream.lock().unwrap_or_else(|e| e.into_inner());
    if !handle.live.load(Ordering::Acquire) {
        return E_INVALIDARG;
    }
    let Some(s) = slot.as_ref().cloned() else {
        return E_INVALIDARG;
    };
    admitted();
    // SAFETY: the title provides one command for this stream.
    let command = unsafe { &*command };
    let status = s.status.get();
    // SAFETY: submissions are serialized by the retained slot guard.
    let next = unsafe { std::ptr::read_volatile(&raw const (*status).submitted) }.wrapping_add(1);
    let input = if s.asynchronous {
        let copy = !command.output.is_null() && !command.input.is_null();
        s.blocks.reserve(copy, next).map(|mut block| {
            // SAFETY: mono 1024-frame convolution input block.
            let raw = unsafe { std::slice::from_raw_parts(command.input, BLOCK_SIZE) };
            block.clear();
            block.extend_from_slice(raw);
            block
        })
    } else {
        None
    };
    let async_dispatch = s.asynchronous;
    let stream_id = s.id as usize;
    let job = Job {
        stream: s,
        input,
        title_input: command.input,
        gains: command.gains,
        output: command.output,
        ticket: next,
    };
    // SAFETY: the status block is polled by title code on other threads.
    unsafe { std::ptr::write_volatile(&raw mut (*status).submitted, next) };
    if !ticket.is_null() {
        // SAFETY: optional out parameter.
        unsafe { ticket.write(next) };
    }
    if async_dispatch {
        if let Err(job) = dispatch(stream_id, job) {
            run_dsp(job);
        }
    } else {
        run_dsp(job);
    }
    // A close must observe the reservation/send or the completed inline write.
    drop(slot);
    S_OK
}

fn run_dsp(job: Job) {
    let Job { stream: s, input, title_input, gains, output, ticket } = job;
    let mut result = S_OK;
    if !output.is_null() {
        let mut conv_guard = s.convolution.lock().unwrap_or_else(|e| e.into_inner());
        let inline;
        let given: Option<&[f32; BLOCK_SIZE]> = match input.as_deref() {
            Some(copied) => copied.try_into().ok(),
            None if !title_input.is_null() && conv_guard.is_some() => {
                // SAFETY: synchronous submission keeps the full input block live;
                // reading into a private local preserves overlapping buffer safety.
                inline = unsafe { title_input.cast::<[f32; BLOCK_SIZE]>().read_unaligned() };
                Some(&inline)
            }
            None => None,
        };
        match (conv_guard.as_mut(), given) {
            (Some(conv), Some(in_arr)) => {
                // SAFETY: output holds one block and `in_arr` is private.
                let out_slice = unsafe { std::slice::from_raw_parts_mut(output, BLOCK_SIZE) };
                if reverb_enabled() {
                    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let out_arr: &mut [f32; BLOCK_SIZE] = out_slice
                            .try_into()
                            .expect("BLOCK_SIZE slice converts to array");
                        conv.prepare(in_arr).write(out_arr, gains);
                    }));
                    if ran.is_err() {
                        tracing::error!("audio DSP: convolution panicked; outputting silence and disabling stream reverb");
                        out_slice.fill(0.0);
                        *conv_guard = None;
                        result = E_FAIL;
                    }
                } else {
                    dry_passthrough(in_arr, out_slice, gains);
                }
            }
            _ => {
                let samples = (s.frames * s.channels) as usize;
                // SAFETY: the title's output buffer holds one block of the stream.
                unsafe { std::ptr::write_bytes(output, 0, samples) };
            }
        }
    }
    let status = s.status.get();
    // SAFETY: release fence ensures output samples are visible before `completed`.
    unsafe {
        std::ptr::write_volatile(&raw mut (*status).result, result);
        fence(Ordering::Release);
        std::ptr::write_volatile(&raw mut (*status).completed, ticket);
    }
    if s.asynchronous {
        s.blocks.complete(input);
    }
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "dsp",
        dlls: &["chad.dll"],
        exports: vec![
            hle_export!(XDspConnectWithMaximumStreamLimit),
            hle_export!(XDspDisconnect),
            hle_export!(XDspActivate),
            hle_export!(XDspDeactivate),
            hle_export!(XDspSubmitCommand),
        ],
    }
}

#[cfg(test)]
pub(super) fn test_desc(kind: u32, frames: u32, channels: u32, ir: &[f32]) -> StreamDesc {
    StreamDesc {
        kind,
        options: 0,
        frames,
        channels,
        ir_floats: ir.len() as u32,
        ir: if ir.is_empty() {
            std::ptr::null()
        } else {
            ir.as_ptr()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::fft::{FFT_SIZE, IFFT_SCALE};
    use super::*;

    #[test]
    fn reverb_switch_defaults_on_and_accepts_off_values() {
        let enabled = |value: Option<&str>| reverb_enabled_value(value.map(std::ffi::OsStr::new));
        assert!(enabled(None));
        assert!(enabled(Some("1")));
        assert!(enabled(Some("true")));
        assert!(!enabled(Some("0")));
        assert!(!enabled(Some("off")));
        assert!(!enabled(Some(" false ")));
        assert!(!enabled(Some("NO")));
        // `set LARP_DSP_REVERB="0"` in cmd stores the quotes.
        assert!(!enabled(Some("\"0\"")));
        // A default-on switch keeps its default for an empty value or a
        // value that is no switch word.
        assert!(enabled(Some("")));
        assert!(enabled(Some("disabled")));
    }

    #[test]
    fn dry_bypass_preserves_input_and_gain_ramp() {
        let input = vec![1.0f32; BLOCK_SIZE];
        let mut output = vec![0.0f32; BLOCK_SIZE];
        dry_passthrough(&input, &mut output, [0.25, 0.75]);
        assert!((output[0] - 0.25).abs() < 1e-6);
        assert!((output[BLOCK_SIZE - 1] - (0.25 + 0.5 * 1023.0 / 1024.0)).abs() < 1e-6);
    }

    #[test]
    fn unsupported_modes_output_silence_and_publish_completion() {
        let mut dsp_mem = vec![0u8; 0x1_0000];
        let mut dsp = std::ptr::null_mut();
        let hr = XDspConnectWithMaximumStreamLimit(
            dsp_mem.as_mut_ptr().cast(),
            dsp_mem.len() as u32,
            1,
            4,
            2,
            &mut dsp,
        );
        assert_eq!(hr, S_OK);
        assert!(!dsp.is_null());

        let dummy_ir = vec![1.0f32; FFT_SIZE];
        for (kind, frames, channels, ir) in [
            (CONVOLUTION, BLOCK_SIZE as u32, 2, &[][..]),
            (CONVOLUTION, 0x200, 1, dummy_ir.as_slice()),
            (2, BLOCK_SIZE as u32, 1, &[][..]),
        ] {
            let desc = test_desc(kind, frames, channels, ir);
            let mut status_ptr = std::ptr::null();
            let mut stream = std::ptr::null_mut();
            assert_eq!(XDspActivate(dsp, &desc, &mut status_ptr, &mut stream), S_OK);
            assert!(!status_ptr.is_null());
            assert!(!stream.is_null());

            let samples = (frames * channels) as usize;
            let input = vec![1.0f32; samples];
            let mut output = vec![1.0f32; samples + 16];
            let cmd = Command {
                gains: [1.0, 1.0],
                input: input.as_ptr(),
                output: output.as_mut_ptr(),
                reserved: 0,
            };
            let mut ticket = 0u32;
            assert_eq!(XDspSubmitCommand(stream, &cmd, &mut ticket), S_OK);
            assert_eq!(ticket, 1);
            assert!(output[..samples].iter().all(|&s| s == 0.0));
            assert!(output[samples..].iter().all(|&s| s == 1.0));

            // SAFETY: `status_ptr` points to the stream's live status block until deactivation.
            let status = unsafe { &*status_ptr };
            assert_eq!(status.submitted, 1);
            assert_eq!(status.completed, 1);
            assert_eq!(status.result, S_OK);

            assert_eq!(XDspDeactivate(stream), S_OK);
        }

        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    #[test]
    fn active_mono_convolution_runs_through_submit_command() {
        if ran_wet_in_child(
            "active_mono_convolution_runs_through_submit_command",
            false,
        ) {
            return;
        }
        let mut input = vec![0.0f32; BLOCK_SIZE];
        input[0] = 1.0;
        let mut output = vec![0.0f32; BLOCK_SIZE];
        submit_mono_block(input.as_ptr(), output.as_mut_ptr());

        for (i, &sample) in output.iter().enumerate() {
            let n = (BLOCK_SIZE + i) as f32;
            let gain = 0.25 + 0.5 * (i as f32 / BLOCK_SIZE as f32);
            let expected = 2.0
                * (2.0 * std::f32::consts::PI * 4.0 * n / FFT_SIZE as f32).cos()
                * IFFT_SCALE
                * gain;
            assert!(
                (sample - expected).abs() < 1e-5,
                "sample {i}: {sample} vs {expected}"
            );
        }
    }

    #[test]
    fn overlapping_mono_buffers_match_disjoint_output() {
        let mut input = [0.0; BLOCK_SIZE];
        input[0] = 1.0;
        input[BLOCK_SIZE - 1] = -0.5;
        let mut reference = [0.0; BLOCK_SIZE];
        submit_mono_block(input.as_ptr(), reference.as_mut_ptr());
        assert!(reference.iter().any(|&sample| sample != 0.0));

        for (src, dst) in [(0, 0), (0, 1), (1, 0)] {
            let mut samples = [0.0; BLOCK_SIZE + 1];
            samples[src..src + BLOCK_SIZE].copy_from_slice(&input);
            let base = samples.as_mut_ptr();
            submit_mono_block(base.wrapping_add(src), base.wrapping_add(dst));
            assert_eq!(
                samples[dst..dst + BLOCK_SIZE],
                reference,
                "input offset {src}, output offset {dst}"
            );
        }
    }

    /// Own a real connection and one mono stream across successive blocks.
    /// Keeping the title memory alive also makes this fixture usable for A/B.
    struct WetStreamProbe {
        dsp: *mut Dsp,
        stream: *mut StreamHandle,
        status: *const Status,
        ticket: u32,
        _dsp_mem: Vec<u8>,
    }

    impl WetStreamProbe {
        fn new(ir: &[f32]) -> Self {
            let mut dsp_mem = vec![0u8; 0x1_0000];
            let mut dsp = std::ptr::null_mut();
            assert_eq!(XDspConnectWithMaximumStreamLimit(
                dsp_mem.as_mut_ptr().cast(), dsp_mem.len() as u32, 1, 1, 2, &mut dsp
            ), S_OK);
            let mut probe = Self {
                dsp,
                stream: std::ptr::null_mut(),
                status: std::ptr::null(),
                ticket: 0,
                _dsp_mem: dsp_mem,
            };
            let desc = test_desc(CONVOLUTION, BLOCK_SIZE as u32, 1, ir);
            assert_eq!(XDspActivate(dsp, &desc, &mut probe.status, &mut probe.stream), S_OK);
            probe
        }

        fn submit(&mut self, input: *const f32, output: *mut f32, gains: [f32; 2]) {
            let cmd = Command { gains, input, output, reserved: 0 };
            let mut ticket = 0;
            assert_eq!(XDspSubmitCommand(self.stream, &cmd, &mut ticket), S_OK);
            self.ticket += 1;
            assert_eq!(ticket, self.ticket);
            // SAFETY: this test-owned stream retains its status until deactivation.
            let status = unsafe { &*self.status };
            assert_eq!((status.submitted, status.completed, status.result), (ticket, ticket, S_OK));
        }
    }

    impl Drop for WetStreamProbe {
        fn drop(&mut self) {
            if !self.stream.is_null() {
                XDspDeactivate(self.stream);
            }
            if !self.dsp.is_null() {
                XDspDisconnect(self.dsp);
            }
        }
    }

    // Tests normally run inline; inject a FIFO sink for an actual submit
    // without starting time-critical Windows workers.
    fn force_async(probe: &WetStreamProbe) -> Arc<Stream> {
        let handle = live_handle(probe.stream).unwrap();
        let mut slot = handle.stream.lock().unwrap();
        let stream = slot.as_mut().unwrap();
        Arc::get_mut(stream).unwrap().asynchronous = true;
        Arc::clone(stream)
    }

    #[test]
    fn dsp_close_waits_for_an_admitted_submit_and_disconnect_for_retired_drain() {
        use std::sync::mpsc;
        const TIMEOUT: Duration = Duration::from_secs(5);
        let mut ir = vec![0.0; FFT_SIZE];
        ir[8] = 1.0;
        let mut probe = WetStreamProbe::new(&ir);
        let held = force_async(&probe);
        let stream = probe.stream as usize;
        let dsp = probe.dsp as usize;
        let mut input = vec![0.0f32; BLOCK_SIZE];
        input[0] = 1.0;
        let mut output = vec![f32::NAN; BLOCK_SIZE];
        let input_at = input.as_ptr() as usize;
        let output_at = output.as_mut_ptr() as usize;
        let shell = live_handle(probe.stream).unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let (queued_tx, queued_rx) = mpsc::channel();
        let (worker_tx, worker_rx) = mpsc::channel();
        let (run_tx, run_rx) = mpsc::channel();
        // All threads are scoped to the title buffers. The fake worker always
        // completes accepted work, including on an expired or dropped gate.
        let observations = std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                if let Ok(job) = queued_rx.recv() {
                    let _ = worker_tx.send(());
                    let _ = run_rx.recv_timeout(Duration::from_secs(30));
                    run_dsp(job);
                    true
                } else { false }
            });
            let submitter = scope.spawn(move || {
                let cmd = Command { gains: [0.25, 0.75], input: input_at as *const f32, output: output_at as *mut f32, reserved: 0 };
                let mut ticket = 0;
                let hr = submit_command(stream as *mut StreamHandle, &cmd, &mut ticket, || {
                    let _ = entered_tx.send(());
                    let _ = resume_rx.recv_timeout(TIMEOUT);
                }, |_, job| queued_tx.send(job).map_err(|e| e.0));
                (hr, ticket)
            });
            let entered = entered_rx.recv_timeout(TIMEOUT).is_ok();
            let admission_locked = shell.stream.try_lock().is_err();
            let deactivator = scope.spawn(move || XDspDeactivate(stream as *mut StreamHandle));
            let since = std::time::Instant::now();
            while shell.live.load(Ordering::Acquire) && since.elapsed() < TIMEOUT {
                std::thread::yield_now();
            }
            let close_started = !shell.live.load(Ordering::Acquire);
            let _ = resume_tx.send(());
            let submitted = submitter.join();
            let queued = worker_rx.recv_timeout(TIMEOUT).is_ok();
            let since = std::time::Instant::now();
            while held.blocks.state.lock().unwrap().waiters == 0
                && !deactivator.is_finished() && since.elapsed() < TIMEOUT {
                std::thread::yield_now();
            }
            let draining = held.blocks.state.lock().unwrap().waiters != 0;
            let drain_locked = shell.stream.try_lock().is_err();
            let (disconnect_tx, disconnect_rx) = mpsc::channel();
            // The disconnector now owns connection retirement. On a failure
            // the probe must not attempt a second disconnect.
            probe.stream = std::ptr::null_mut();
            probe.dsp = std::ptr::null_mut();
            let disconnector = scope.spawn(move || {
                disconnect_with(dsp as *mut Dsp, || { let _ = disconnect_tx.send(()); })
            });
            let disconnect_started = disconnect_rx.recv_timeout(TIMEOUT).is_ok();
            let _ = run_tx.send(());
            let worked = worker.join();
            let deactivated = deactivator.join();
            let disconnected = disconnector.join();
            (entered, admission_locked, close_started, queued, draining, drain_locked,
                disconnect_started, submitted, worked, deactivated, disconnected)
        });
        let (entered, admission_locked, close_started, queued, draining, drain_locked,
            disconnect_started, submitted, worked, deactivated, disconnected) = observations;
        let submitted = submitted.unwrap();
        let deactivated = deactivated.unwrap();
        let disconnected = disconnected.unwrap();
        assert!(entered && queued && worked.unwrap(), "the controlled worker received the admitted job");
        assert_eq!(submitted, (S_OK, 1));
        assert!(admission_locked && close_started, "accepted submission is serialized with close");
        assert!(draining && drain_locked && disconnect_started, "retired drain keeps the connection waiting");
        assert_eq!((deactivated, disconnected), (S_OK, S_OK));
        assert_eq!(held.blocks.state.lock().unwrap().in_flight, 0);
        // SAFETY: held owns the status after both close paths; no writer remains.
        let status = unsafe { &*held.status.get() };
        assert_eq!((status.submitted, status.completed, status.result), (1, 1, S_OK));
        assert!(output.iter().all(|v| v.is_finite()));
    }
    #[test]
    fn dsp_submit_pin_survives_disconnect_before_slot_admission() {
        use std::sync::mpsc;
        const TIMEOUT: Duration = Duration::from_secs(5);
        let mut ir = vec![0.0; FFT_SIZE];
        ir[8] = 1.0;
        let mut probe = WetStreamProbe::new(&ir);
        let stream = probe.stream as usize;
        let dsp = probe.dsp as usize;
        let weak = Arc::downgrade(&live_handle(probe.stream).unwrap());
        let input = vec![0.0f32; BLOCK_SIZE];
        let mut output = vec![42.0f32; BLOCK_SIZE];
        let input_at = input.as_ptr() as usize;
        let output_at = output.as_mut_ptr() as usize;
        let (pinned_tx, pinned_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let observations = std::thread::scope(|scope| {
            let submitter = scope.spawn(move || {
                let cmd = Command { gains: [1.0; 2], input: input_at as *const f32, output: output_at as *mut f32, reserved: 0 };
                let mut ticket = 0xff;
                let hr = submit_pinned_command(stream as *mut StreamHandle, &cmd, &mut ticket, || {
                    let _ = pinned_tx.send(());
                    let _ = resume_rx.recv_timeout(TIMEOUT);
                }, || {}, |_, job| Err(job));
                (hr, ticket)
            });
            let pinned = pinned_rx.recv_timeout(TIMEOUT).is_ok();
            // The input/output stay alive through the scoped join. There is
            // no admitted job here, so Disconnect can return before resume.
            probe.stream = std::ptr::null_mut();
            probe.dsp = std::ptr::null_mut();
            let disconnected = XDspDisconnect(dsp as *mut Dsp);
            let held_after_disconnect = weak.upgrade().is_some();
            let _ = resume_tx.send(());
            let submitted = submitter.join();
            (pinned, disconnected, held_after_disconnect, submitted)
        });
        let (pinned, disconnected, held_after_disconnect, submitted) = observations;
        assert!(pinned && held_after_disconnect, "the paused entry pins its shell");
        assert_eq!(disconnected, S_OK);
        assert_eq!(submitted.unwrap(), (E_INVALIDARG, 0xff));
        assert!(weak.upgrade().is_none(), "entry releases its final pin on return");
        assert!(output.iter().all(|v| *v == 42.0));
    }

    #[test]
    fn dsp_retire_pin_survives_disconnect_winning_the_slot() {
        use std::sync::mpsc;
        const TIMEOUT: Duration = Duration::from_secs(5);
        let mut ir = vec![0.0; FFT_SIZE];
        ir[8] = 1.0;
        let mut probe = WetStreamProbe::new(&ir);
        let stream = probe.stream as usize;
        let dsp = probe.dsp as usize;
        let shell = live_handle(probe.stream).unwrap();
        let weak = Arc::downgrade(&shell);
        let active = Arc::clone(&shell.active);
        drop(shell);
        let (pinned_tx, pinned_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let observations = std::thread::scope(|scope| {
            let deactivator = scope.spawn(move || {
                retire_with(stream as *mut StreamHandle, || {
                    let _ = pinned_tx.send(());
                    let _ = resume_rx.recv_timeout(TIMEOUT);
                })
            });
            let pinned = pinned_rx.recv_timeout(TIMEOUT).is_ok();
            let removed = live_handle(stream as *mut StreamHandle).is_none();
            probe.stream = std::ptr::null_mut();
            probe.dsp = std::ptr::null_mut();
            let disconnected = XDspDisconnect(dsp as *mut Dsp);
            let held_after_disconnect = weak.upgrade().is_some();
            let _ = resume_tx.send(());
            let retired = deactivator.join();
            (pinned, removed, disconnected, held_after_disconnect, retired)
        });
        let (pinned, removed, disconnected, held_after_disconnect, retired) = observations;
        assert!(pinned && removed && held_after_disconnect, "retire keeps its removed shell alive");
        assert_eq!(disconnected, S_OK);
        assert!(retired.unwrap(), "the unique registry removal succeeds even if Disconnect got the slot");
        assert_eq!(active.load(Ordering::Acquire), 0);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn dsp_concurrent_submits_publish_fifo_tickets_and_refused_send_runs_inline() {
        use std::sync::mpsc;
        let mut ir = vec![0.0; FFT_SIZE];
        ir[8] = 1.0;
        let probe = WetStreamProbe::new(&ir);
        let held = force_async(&probe);
        let stream = probe.stream as usize;
        let input = vec![0.0f32; BLOCK_SIZE];
        let input_at = input.as_ptr() as usize;
        let mut out = [vec![f32::NAN; BLOCK_SIZE], vec![f32::NAN; BLOCK_SIZE]];
        let (queued_tx, queued_rx) = mpsc::channel::<Job>();
        let start = (Mutex::new(false), Condvar::new());
        let (results, observed) = std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                let mut observed = Vec::new();
                for job in queued_rx {
                    observed.push(job.ticket);
                    run_dsp(job);
                }
                observed
            });
            let jobs = out.each_mut().map(|output| {
                let output_at = output.as_mut_ptr() as usize;
                let tx = queued_tx.clone();
                let start = &start;
                scope.spawn(move || {
                    let cmd = Command { gains: [1.0; 2], input: input_at as *const f32, output: output_at as *mut f32, reserved: 0 };
                    let mut ticket = 0;
                    let guard = start.0.lock().unwrap_or_else(|e| e.into_inner());
                    let gate = start.1.wait_timeout_while(guard, Duration::from_secs(5), |go| !*go)
                        .unwrap_or_else(|e| e.into_inner());
                    drop(gate);
                    let hr = submit_command(stream as *mut StreamHandle, &cmd, &mut ticket, || {}, |_, job| tx.send(job).map_err(|e| e.0));
                    (hr, ticket)
                })
            });
            // No thread may be stranded on an unbounded barrier during a
            // failing assertion. The worker consumes all jobs before joins
            // are unwrapped or the title backing memory leaves this scope.
            drop(queued_tx);
            *start.0.lock().unwrap() = true;
            start.1.notify_all();
            let results = jobs.map(|job| job.join());
            (results, worker.join())
        });
        let observed = observed.unwrap();
        let results = results.map(|result| result.unwrap());
        let mut tickets = results.map(|(hr, ticket)| { assert_eq!(hr, S_OK); ticket });
        tickets.sort_unstable();
        assert_eq!(tickets, [1, 2]);
        assert_eq!(observed, [1, 2], "ticket publication follows queue order");
        assert!(out.iter().flatten().all(|v| v.is_finite()));
        let mut fallback = vec![f32::NAN; BLOCK_SIZE];
        let cmd = Command { gains: [1.0; 2], input: input.as_ptr(), output: fallback.as_mut_ptr(), reserved: 0 };
        let mut ticket = 0;
        assert_eq!(submit_command(stream as *mut StreamHandle, &cmd, &mut ticket, || {}, |_, job| Err(job)), S_OK);
        assert_eq!(ticket, 3);
        assert!(fallback.iter().all(|v| v.is_finite()));
        assert_eq!(held.blocks.state.lock().unwrap().in_flight, 0);
        // SAFETY: all jobs have completed and the probe still owns the live stream.
        let status = unsafe { &*held.status.get() };
        assert_eq!((status.submitted, status.completed, status.result), (3, 3, S_OK));
    }

    fn probe_ir(partitions: usize) -> Vec<f32> {
        let mut ir = vec![0.0; partitions * FFT_SIZE];
        for (partition, values) in ir.chunks_exact_mut(FFT_SIZE).enumerate() {
            values[2 * (4 + partition % 32)] = 1.0 / (partition + 1) as f32;
            values[2 * (7 + partition % 32) + 1] = -0.5 / (partition + 1) as f32;
        }
        ir
    }

    // The production switch is latched process-wide. Do not set it in the parent
    // test binary, and do not silently skip the wet path when it is off.
    fn ran_wet_in_child(name: &str, ignored: bool) -> bool {
        if reverb_enabled() {
            return false;
        }
        // A broken parser must fail instead of spawning unbounded children.
        assert_ne!(
            std::env::var_os("LARP_DSP_REVERB").as_deref(),
            Some(std::ffi::OsStr::new("1"))
        );
        let (_, module) = module_path!().split_once("::").expect("test module");
        let mut cmd = std::process::Command::new(std::env::current_exe().expect("test executable"));
        cmd.env("LARP_DSP_REVERB", "1")
            .arg("--exact")
            .arg(format!("{module}::{name}"))
            .arg("--nocapture");
        if ignored {
            cmd.arg("--ignored");
        }
        let child = cmd.output().expect("run wet DSP fixture");
        let stdout = String::from_utf8_lossy(&child.stdout);
        let stderr = String::from_utf8_lossy(&child.stderr);
        // libtest also exits zero when an exact name matches no tests.
        assert!(
            child.status.success()
                && stdout.lines().any(|line| line.starts_with("test result: ok. 1 passed;")),
            "wet fixture {name} did not run successfully:\n{stdout}{stderr}"
        );
        if ignored {
            print!("{stdout}");
        }
        true
    }

    /// The wet stream consumes each full block before writing another.
    /// Keep actual multi-partition history across eight distinct commands
    /// and compare both directions of partial overlap, not just in-place.
    #[test]
    fn wet_overlap_across_blocks_matches_disjoint_bit_for_bit() {
        if ran_wet_in_child("wet_overlap_across_blocks_matches_disjoint_bit_for_bit", false) {
            return;
        }
        let ir = probe_ir(3);
        let mut disjoint = WetStreamProbe::new(&ir);
        let layouts = [(1, 1), (1, 2), (2, 1), (1, 258), (258, 1)];
        let mut overlapping: Vec<_> = layouts.iter().map(|_| WetStreamProbe::new(&ir)).collect();
        let mut saw_nonzero = false;
        for round in 0..8 {
            let mut input = [0.0; BLOCK_SIZE];
            for (i, sample) in input.iter_mut().enumerate() {
                *sample = if (round + i) % 17 == 0 { -0.0 } else { ((round * 31 + i) % 257) as f32 / 128.0 - 1.0 };
            }
            // The input sanitizer and history must remain identical too.
            input[17] = f32::NAN;
            input[83] = f32::INFINITY;
            input[99] = f32::NEG_INFINITY;
            input[127] = f32::from_bits(1);
            let gains = match round % 3 {
                0 => [0.25, 0.75],
                1 => [-0.5, 0.125],
                _ => [1.0, 1.0],
            };
            let mut expected = [0.0; BLOCK_SIZE];
            disjoint.submit(input.as_ptr(), expected.as_mut_ptr(), gains);
            assert!(expected.iter().all(|sample| sample.is_finite()));
            saw_nonzero |= expected.iter().any(|&v| v != 0.0);
            for ((src, dst), probe) in layouts.into_iter().zip(&mut overlapping) {
                let mut samples = vec![23.0; BLOCK_SIZE + 260];
                samples[src..src + BLOCK_SIZE].copy_from_slice(&input);
                let before = samples.clone();
                let base = samples.as_mut_ptr();
                probe.submit(base.wrapping_add(src), base.wrapping_add(dst), gains);
                assert!(samples[dst..dst + BLOCK_SIZE].iter().map(|v| v.to_bits())
                    .eq(expected.iter().map(|v| v.to_bits())),
                    "block {round}, input offset {src}, output offset {dst}");
                assert!(samples[..dst].iter().chain(&samples[dst + BLOCK_SIZE..])
                    .map(|v| v.to_bits()).eq(before[..dst].iter().chain(&before[dst + BLOCK_SIZE..])
                    .map(|v| v.to_bits())), "writes must stay inside the output block");
            }
        }
        assert!(saw_nonzero, "IR fixture must exercise actual wet output");
    }

    /// Transplant this fixture unchanged into the exact base and alternate
    /// fresh quiet-host runs. Times cover actual submit/status/ring processing,
    /// not source buffer setup, device playback, or frame rate.
    /// Run one side on an idle Windows device with:
    /// `cargo test -p larp-hle --release wet_command_snapshot_cost -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore = "component A/B; run separately on a quiet machine"]
    fn wet_command_snapshot_cost() {
        use std::{hint::black_box, time::Instant};
        if ran_wet_in_child("wet_command_snapshot_cost", true) {
            return;
        }
        const BATCH: usize = 128;
        for partitions in [1, 4, 16, 40] {
            let ir = probe_ir(partitions);
            for (src, dst) in [(0, BLOCK_SIZE), (0, 0), (0, 1)] {
                let mut fixture = WetStreamProbe::new(&ir);
                // Each command has a distinct prepared buffer. Restore title
                // input outside timed batches, including the in-place case.
                let mut blocks = vec![[0.0f32; 2 * BLOCK_SIZE]; BATCH];
                let mut times = Vec::new();
                for pass in 0..8 {
                    for (n, block) in blocks.iter_mut().enumerate() {
                        for (i, sample) in block[src..src + BLOCK_SIZE].iter_mut().enumerate() {
                            *sample = ((n * 31 + i) % 257) as f32 / 128.0 - 1.0;
                        }
                    }
                    let started = Instant::now();
                    for block in black_box(&mut blocks) {
                        let base = block.as_mut_ptr();
                        fixture.submit(
                            base.wrapping_add(src),
                            base.wrapping_add(dst),
                            [0.25, 0.75],
                        );
                    }
                    let ns = started.elapsed().as_nanos() / BATCH as u128;
                    black_box(&blocks);
                    if pass != 0 {
                        times.push(ns);
                    }
                }
                times.sort_unstable();
                let median = times[times.len() / 2];
                let spread = times[times.len() - 1] - times[0];
                println!(
                    "wet partitions={partitions} src={src} dst={dst}: median={median} ns/command spread={spread} ns samples={times:?}"
                );
            }
        }
    }

    // Each layout needs a fresh stream so the convolution history starts empty.
    fn submit_mono_block(input: *const f32, output: *mut f32) {
        let mut dsp_mem = vec![0u8; 0x1_0000];
        let mut dsp = std::ptr::null_mut();
        assert_eq!(
            XDspConnectWithMaximumStreamLimit(
                dsp_mem.as_mut_ptr().cast(),
                dsp_mem.len() as u32,
                1,
                4,
                2,
                &mut dsp,
            ),
            S_OK
        );

        let mut ir = vec![0.0f32; FFT_SIZE];
        ir[2 * 4] = 1.0;
        let desc = test_desc(CONVOLUTION, BLOCK_SIZE as u32, 1, &ir);
        let mut status_ptr = std::ptr::null();
        let mut stream = std::ptr::null_mut();
        assert_eq!(XDspActivate(dsp, &desc, &mut status_ptr, &mut stream), S_OK);

        let cmd = Command {
            gains: [0.25, 0.75],
            input,
            output,
            reserved: 0,
        };
        let mut ticket = 0u32;
        assert_eq!(XDspSubmitCommand(stream, &cmd, &mut ticket), S_OK);
        assert_eq!(ticket, 1);

        // SAFETY: `status_ptr` points to the stream's live status block until deactivation.
        let status = unsafe { &*status_ptr };
        assert_eq!(
            (status.submitted, status.completed, status.result),
            (1, 1, S_OK)
        );

        assert_eq!(XDspDeactivate(stream), S_OK);
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    fn connect_and_activate(max_streams: u32) -> (*mut Dsp, Vec<*mut StreamHandle>) {
        let mut dsp_mem = vec![0u8; 0x1_0000];
        let mut dsp = std::ptr::null_mut();
        assert_eq!(
            XDspConnectWithMaximumStreamLimit(
                dsp_mem.as_mut_ptr().cast(),
                dsp_mem.len() as u32,
                1,
                max_streams,
                2,
                &mut dsp,
            ),
            S_OK
        );
        let ir = vec![0.0f32; FFT_SIZE];
        let desc = test_desc(CONVOLUTION, BLOCK_SIZE as u32, 1, &ir);
        let mut streams = Vec::new();
        for _ in 0..max_streams {
            let mut status_ptr = std::ptr::null();
            let mut stream = std::ptr::null_mut();
            assert_eq!(XDspActivate(dsp, &desc, &mut status_ptr, &mut stream), S_OK);
            streams.push(stream);
        }
        (dsp, streams)
    }

    /// Activates one more stream on a connection, asserting it is accepted.
    fn activate_one(dsp: *mut Dsp) -> *mut StreamHandle {
        let ir = vec![0.0f32; FFT_SIZE];
        let desc = test_desc(CONVOLUTION, BLOCK_SIZE as u32, 1, &ir);
        let mut status_ptr = std::ptr::null();
        let mut stream = std::ptr::null_mut();
        assert_eq!(XDspActivate(dsp, &desc, &mut status_ptr, &mut stream), S_OK);
        stream
    }

    #[test]
    fn single_deactivate_returns_slot_to_pool() {
        let (dsp, streams) = connect_and_activate(1);
        let stream = streams[0];
        assert_eq!(XDspDeactivate(stream), S_OK);

        // The slot is back in the pool: a later activation on the same DSP
        // still succeeds.
        let second = activate_one(dsp);
        assert_eq!(XDspDeactivate(second), S_OK);
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    /// A repeated deactivation must be rejected by stream identity, not by an
    /// aggregate count: with two slots, a duplicate deactivation of A must not
    /// take B's slot, and must not free A a second time.
    #[test]
    fn second_deactivate_of_same_stream_is_rejected_and_leaves_other_stream_live() {
        let (dsp, streams) = connect_and_activate(2);
        let (a, b) = (streams[0], streams[1]);

        assert_eq!(XDspDeactivate(a), S_OK);
        // The retained handle shell rejects submit after its stream has been dropped.
        let stale_command = Command {
            gains: [1.0, 1.0],
            input: std::ptr::null(),
            output: std::ptr::null_mut(),
            reserved: 0,
        };
        assert_eq!(XDspSubmitCommand(a, &stale_command, std::ptr::null_mut()), E_INVALIDARG);
        // A second deactivate is rejected by the live-handle registry.
        assert_eq!(XDspDeactivate(a), E_INVALIDARG);

        // B's slot survived the rejected call, so B still deactivates cleanly.
        assert_eq!(XDspDeactivate(b), S_OK);

        // Both slots are free again: two fresh activations succeed.
        let fresh = [activate_one(dsp), activate_one(dsp)];
        for stream in fresh {
            assert_eq!(XDspDeactivate(stream), S_OK);
        }
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    /// Pairs the two-stream duplicate-deactivation check with live command
    /// playback: deactivating A twice must leave B playing cleanly and free
    /// only A's single slot so a replacement C starts and plays alongside B
    /// while a third stream is rejected.
    #[test]
    fn duplicate_deactivate_keeps_other_stream_playing_and_frees_one_slot_for_replacement() {
        if ran_wet_in_child(
            "duplicate_deactivate_keeps_other_stream_playing_and_frees_one_slot_for_replacement",
            false,
        ) {
            return;
        }
        let mut dsp_mem = vec![0u8; 0x1_0000];
        let mut dsp = std::ptr::null_mut();
        assert_eq!(
            XDspConnectWithMaximumStreamLimit(
                dsp_mem.as_mut_ptr().cast(),
                dsp_mem.len() as u32,
                1,
                2,
                2,
                &mut dsp,
            ),
            S_OK
        );

        let mut ir = vec![0.0f32; FFT_SIZE];
        ir[2 * 4] = 1.0;
        let desc = test_desc(CONVOLUTION, BLOCK_SIZE as u32, 1, &ir);

        let activate = |dsp: *mut Dsp| -> (*mut StreamHandle, *const Status) {
            let mut status_ptr = std::ptr::null();
            let mut stream = std::ptr::null_mut();
            assert_eq!(XDspActivate(dsp, &desc, &mut status_ptr, &mut stream), S_OK);
            (stream, status_ptr)
        };

        let mut input = vec![0.0f32; BLOCK_SIZE];
        input[0] = 1.0;
        let submit_and_verify =
            |stream: *mut StreamHandle, status_ptr: *const Status, expected_ticket: u32| {
                let mut output = vec![0.0f32; BLOCK_SIZE];
                let cmd = Command {
                    gains: [0.25, 0.75],
                    input: input.as_ptr(),
                    output: output.as_mut_ptr(),
                    reserved: 0,
                };
                let mut ticket = 0u32;
                assert_eq!(XDspSubmitCommand(stream, &cmd, &mut ticket), S_OK);
                assert_eq!(ticket, expected_ticket);
                // SAFETY: `status_ptr` belongs to the live stream until deactivation.
                let status = unsafe { &*status_ptr };
                assert_eq!(
                    (status.submitted, status.completed, status.result),
                    (expected_ticket, expected_ticket, S_OK)
                );
                for (i, &sample) in output.iter().enumerate() {
                    let n = (BLOCK_SIZE + i) as f32;
                    let gain = 0.25 + 0.5 * (i as f32 / BLOCK_SIZE as f32);
                    let expected = 2.0
                        * (2.0 * std::f32::consts::PI * 4.0 * n / FFT_SIZE as f32).cos()
                        * IFFT_SCALE
                        * gain;
                    assert!(
                        (sample - expected).abs() < 1e-5,
                        "sample {i}: {sample} vs {expected}"
                    );
                }
            };

        let (a, status_a) = activate(dsp);
        let (b, status_b) = activate(dsp);
        submit_and_verify(a, status_a, 1);
        submit_and_verify(b, status_b, 1);

        // Deactivate A twice: the second call must fail without affecting B.
        assert_eq!(XDspDeactivate(a), S_OK);
        assert_eq!(XDspDeactivate(a), E_INVALIDARG);

        // B keeps playing through the duplicate deactivation of A.
        submit_and_verify(b, status_b, 2);

        // Start replacement C in A's freed slot; both slots are now occupied,
        // so a third simultaneous stream must be rejected.
        let (c, status_c) = activate(dsp);
        assert_ne!(c as usize, a as usize, "replacement reused retired stream address");
        let mut extra_status = std::ptr::null();
        let mut extra_stream = std::ptr::null_mut();
        assert_eq!(
            XDspActivate(dsp, &desc, &mut extra_status, &mut extra_stream),
            E_OUTOFMEMORY
        );

        // Both the replacement C and the original survivor B play cleanly.
        submit_and_verify(c, status_c, 1);
        submit_and_verify(b, status_b, 3);

        assert_eq!(XDspDeactivate(c), S_OK);
        assert_eq!(XDspDeactivate(b), S_OK);
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    /// A retired handle shell remains reserved until disconnect, so a replacement
    /// gets a distinct address and replaying A cannot deactivate the replacement.
    #[test]
    fn stale_handle_cannot_deactivate_its_replacement() {
        let (dsp, streams) = connect_and_activate(2);
        let (a, b) = (streams[0], streams[1]);

        assert_eq!(XDspDeactivate(a), S_OK);
        // A new stream reuses the active slot, not A's retained handle address.
        let c = activate_one(dsp);
        assert_ne!(c as usize, a as usize, "a deactivated stream's address was reused");

        // Replaying A's handle must be rejected, and must never free C.
        assert_eq!(XDspDeactivate(a), E_INVALIDARG);
        // A replay after C is live must still be rejected.
        assert_eq!(XDspDeactivate(a), E_INVALIDARG);

        // C survived the replays, so it still deactivates cleanly.
        assert_eq!(XDspDeactivate(c), S_OK);
        // B was never touched by any of the above.
        assert_eq!(XDspDeactivate(b), S_OK);
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    /// A handle shell's address is never handed to a later stream on the same
    /// connection, so a stale title pointer cannot alias a replacement.
    #[test]
    fn deactivated_handle_addresses_are_never_reused() {
        let mut dsp_mem = vec![0u8; 0x1_0000];
        let mut dsp = std::ptr::null_mut();
        assert_eq!(
            XDspConnectWithMaximumStreamLimit(
                dsp_mem.as_mut_ptr().cast(),
                dsp_mem.len() as u32,
                1,
                2,
                2,
                &mut dsp,
            ),
            S_OK
        );
        let mut seen: Vec<usize> = Vec::new();
        for _ in 0..32 {
            let stream = activate_one(dsp);
            let address = stream as usize;
            assert!(!seen.contains(&address), "address {address:#x} was reused");
            seen.push(address);
            assert_eq!(XDspDeactivate(stream), S_OK);
        }
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    /// Two concurrent deactivations of one stream must retire it exactly once.
    /// The registry transition is serialized, so only one caller can take the
    /// stream from its retained handle shell.
    #[test]
    fn concurrent_deactivate_of_one_stream_retires_it_exactly_once() {
        const CALLERS: usize = 2;
        let (dsp, streams) = connect_and_activate(1);
        let stream = streams[0];

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(CALLERS));
        let handles: Vec<_> = (0..CALLERS)
            .map(|_| {
                let barrier = std::sync::Arc::clone(&barrier);
                // The handle crosses threads as an address: `XDspDeactivate`
                // never dereferences it, it only looks the address up.
                let address = stream as usize;
                std::thread::spawn(move || {
                    barrier.wait();
                    XDspDeactivate(address as *mut StreamHandle)
                })
            })
            .collect();
        let results: Vec<HRESULT> = handles.into_iter().map(|h| h.join().unwrap()).collect();

        let ok = results.iter().filter(|&&hr| hr == S_OK).count();
        let invalid = results.iter().filter(|&&hr| hr == E_INVALIDARG).count();
        assert_eq!(
            (ok, invalid),
            (1, CALLERS - 1),
            "exactly one caller may retire the stream, got {results:?}"
        );

        // The stream is retired and its slot returned: the connection still
        // accepts a fresh activation.
        let fresh = activate_one(dsp);
        assert_eq!(XDspDeactivate(fresh), S_OK);
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    #[test]
    fn disconnect_retires_active_streams() {
        let (dsp, _streams) = connect_and_activate(2);
        // XDspDisconnect's debug assertion verifies that every still-live stream
        // was removed and the connection's active counter returned to zero.
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    /// Churn keeps the live limit exact while retaining only small handle shells.
    /// Stream state and status allocations are freed on every deactivation; the
    /// per-connection vector keeps only the opaque shells until disconnect.
    #[test]
    fn churn_keeps_active_limit_with_small_handle_retention() {
        const CONV_CYCLES: u32 = 2_000;
        const HIGH_CHURN_CYCLES: u32 = 100_000;
        const MAX_STREAMS: u32 = 4;
        let (dsp, streams) = connect_and_activate(MAX_STREAMS);
        let dsp_key = dsp as usize;
        for stream in streams {
            assert_eq!(XDspDeactivate(stream), S_OK);
        }

        let mut ir = vec![0.0f32; FFT_SIZE];
        ir[0] = 1.0;
        let conv_desc = test_desc(CONVOLUTION, BLOCK_SIZE as u32, 1, &ir);
        let mut status_ptr = std::ptr::null();
        let mut stream = std::ptr::null_mut();
        assert_eq!(
            XDspActivate(dsp, &conv_desc, &mut status_ptr, &mut stream),
            S_OK
        );
        assert_eq!(XDspDeactivate(stream), S_OK);
        for _ in 1..CONV_CYCLES {
            let mut status_ptr = std::ptr::null();
            let mut stream = std::ptr::null_mut();
            assert_eq!(
                XDspActivate(dsp, &conv_desc, &mut status_ptr, &mut stream),
                S_OK
            );
            assert_eq!(XDspDeactivate(stream), S_OK);
        }

        let non_conv_desc = test_desc(NOT_FOR_CONVOLUTION, BLOCK_SIZE as u32, 1, &[]);
        for _ in 0..HIGH_CHURN_CYCLES {
            let mut status_ptr = std::ptr::null();
            let mut stream = std::ptr::null_mut();
            assert_eq!(
                XDspActivate(dsp, &non_conv_desc, &mut status_ptr, &mut stream),
                S_OK
            );
            assert_eq!(XDspDeactivate(stream), S_OK);
        }

        let expected_handles = (CONV_CYCLES + HIGH_CHURN_CYCLES + MAX_STREAMS) as usize;
        let (reserved, handle_capacity, live_for_owner, active, live_flags, retained_streams) = {
            // SAFETY: the connection remains alive until the final disconnect.
            let dsp_ref = unsafe { &*dsp };
            let handles = dsp_ref.handles.lock().unwrap_or_else(|e| e.into_inner());
            let registry = LIVE.lock().unwrap_or_else(|e| e.into_inner());
            let live_for_owner = registry
                .active
                .values()
                .filter(|entry| entry.owner == dsp_key)
                .count();
            let live_flags = handles
                .iter()
                .filter(|handle| handle.live.load(Ordering::Acquire))
                .count();
            let retained_streams = handles
                .iter()
                .filter(|handle| {
                    handle
                        .stream
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .is_some()
                })
                .count();
            (
                handles.len(),
                handles.capacity(),
                live_for_owner,
                dsp_ref.active.load(Ordering::Acquire),
                live_flags,
                retained_streams,
            )
        };
        assert_eq!(live_for_owner, 0, "no handle may remain in the live registry");
        assert_eq!(active, 0, "the per-connection active count returns to zero");
        assert_eq!(live_flags, 0, "all retired handle shells are marked dead");
        assert_eq!(retained_streams, 0, "stream/status/convolution allocations are freed");
        assert_eq!(reserved, expected_handles);
        assert!(handle_capacity >= reserved);
        assert!(handle_capacity <= reserved * 2, "Vec capacity grew unexpectedly");

        // A retained shell is an Arc pointer, a live flag, and a
        // Mutex<Option<Box<Stream>>>;
        // add a conservative 16-byte allocator-header estimate. The vector stores
        // one Box pointer per handle. Stream, Status and convolution buffers are
        // not retained after deactivate.
        const HANDLE_STRUCT_BUDGET: usize = 32;
        const ALLOCATOR_OVERHEAD_ESTIMATE: usize = 16;
        let shell_bytes = std::mem::size_of::<StreamHandle>();
        assert!(
            shell_bytes <= HANDLE_STRUCT_BUDGET,
            "handle shell grew: {shell_bytes} B"
        );
        let per_handle_bytes = shell_bytes + ALLOCATOR_OVERHEAD_ESTIMATE;
        let retained_bytes =
            reserved * per_handle_bytes + handle_capacity * std::mem::size_of::<usize>();
        let budget = reserved * (HANDLE_STRUCT_BUDGET + ALLOCATOR_OVERHEAD_ESTIMATE)
            + handle_capacity * std::mem::size_of::<usize>();
        eprintln!(
            "dsp churn: {reserved} handles retain ~{retained_bytes} B (budget {budget} B)"
        );
        assert!(
            retained_bytes <= budget,
            "retained handle footprint {retained_bytes} B exceeds budget {budget} B"
        );

        // The limit still holds after churn: max_streams concurrent streams are
        // accepted and the next one is rejected.
        let mut held = Vec::new();
        for _ in 0..MAX_STREAMS {
            let mut held_status = std::ptr::null();
            let mut held_stream = std::ptr::null_mut();
            assert_eq!(
                XDspActivate(dsp, &conv_desc, &mut held_status, &mut held_stream),
                S_OK
            );
            held.push(held_stream);
        }
        assert_eq!(
            XDspActivate(dsp, &conv_desc, &mut status_ptr, &mut stream),
            E_OUTOFMEMORY
        );
        for held_stream in held {
            assert_eq!(XDspDeactivate(held_stream), S_OK);
        }
        assert_eq!(XDspDisconnect(dsp), S_OK);

        // Disconnect removes every live registry entry belonging to this connection.
        let remaining = LIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .values()
            .filter(|entry| entry.owner == dsp_key)
            .count();
        assert_eq!(remaining, 0, "XDspDisconnect must release all live handles");
    }
}

/// Sizes and offsets matching GDK `xdspaudio.h`.
#[cfg(test)]
mod abi {
    use super::*;

    #[test]
    fn layouts_match_the_console() {
        assert_layout!(StreamDesc, 28, {
            kind: 0,
            options: 4,
            frames: 8,
            channels: 12,
            ir_floats: 16,
            ir: 20,
        });
        assert_layout!(Status, 16, {
            submitted: 0,
            completed: 4,
            reserved: 8,
            result: 12,
        });
        assert_layout!(Command, 32, {
            gains: 0,
            input: 8,
            output: 16,
            reserved: 24,
        });
    }
}

#[cfg(test)]
#[test]
fn full_stream_parks_until_one_completion_and_drains_after_the_last() {
    use std::sync::mpsc;
    use std::time::Instant;
    const TIMEOUT: Duration = Duration::from_secs(2);
    let blocks = Arc::new(Blocks::default());
    let wait_for_park = |expected| {
        let start = Instant::now();
        loop {
            let state = blocks.state.lock().unwrap();
            if state.waiters == expected {
                return;
            }
            assert!(start.elapsed() < TIMEOUT);
            drop(state);
            std::thread::yield_now();
        }
    };
    let a = blocks.reserve(true, 1).unwrap();
    let b = blocks.reserve(true, 2).unwrap();
    assert_eq!(blocks.state.lock().unwrap().in_flight, 2);

    let (park_tx, park_rx) = mpsc::channel();
    let producer = std::thread::spawn({
        let blocks = Arc::clone(&blocks);
        move || {
            let block = blocks.reserve(true, 3).unwrap();
            park_tx.send(()).unwrap();
            block
        }
    });
    wait_for_park(1);

    let (drain_tx, drain_rx) = mpsc::channel();
    let drainer = std::thread::spawn({
        let blocks = Arc::clone(&blocks);
        move || {
            blocks.drain();
            drain_tx.send(()).unwrap();
        }
    });
    wait_for_park(2);

    blocks.complete(Some(a));
    park_rx.recv_timeout(TIMEOUT).unwrap();
    let c = producer.join().unwrap();
    assert!(drain_rx.try_recv().is_err());

    blocks.complete(Some(b));
    assert!(drain_rx.try_recv().is_err());
    blocks.complete(Some(c));
    drain_rx.recv_timeout(TIMEOUT).unwrap();
    drainer.join().unwrap();
    assert!(blocks.state.lock().unwrap().spare.is_some());
}
