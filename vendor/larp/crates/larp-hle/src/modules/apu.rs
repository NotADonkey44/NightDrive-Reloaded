//! The console's audio decoder (`xapu.dll`): Opus packets in, float PCM out,
//! and its sample-rate converter (Opus decoded then converted, or float PCM
//! converted), driven by a pitch that ramps toward a target.
//!
//! A title connects once for one kind of processing, gets a block of memory
//! for its packets and output, and then queues per-stream commands
//! (activate, process, reset, deactivate) and dequeues one result per
//! command. We decode each command when it is queued, so its result is ready
//! at once; the order of results is the order of commands.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

pub(crate) mod workers;

use std::alloc::Layout;
use std::cell::{RefCell, UnsafeCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use opus_pure::OpusDecoder;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};

use self::workers::{Pool, Workers};
use super::xasync::E_INVALIDARG;
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleModule, hle_export};

const E_FAIL: HRESULT = 0x8000_4005_u32 as i32;
const E_NOTIMPL: HRESULT = 0x8000_4001_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;
const QUEUE_FULL: HRESULT = 0x8AC8_1000_u32 as i32;
/// No result yet, which titles poll for.
pub(crate) const PENDING_RESULTS: HRESULT = 0x8AC8_1001_u32 as i32;
const INVALID_COMMAND: HRESULT = 0x8AC8_1002_u32 as i32;
const INVALID_STREAM: HRESULT = 0x8AC8_1003_u32 as i32;
const ALREADY_ACTIVE: HRESULT = 0x8AC8_1005_u32 as i32;
const BAD_PACKET: HRESULT = 0x8AC8_1008_u32 as i32;

/// Processing kinds (`XApuProcessType`).
const DECODE_OPUS: u32 = 1;
const DECODE_CONVERT_OPUS: u32 = 2;
const CONVERT_PCM: u32 = 3;

const ACTIVATE: u32 = 1;
const DEACTIVATE: u32 = 2;
const PROCESS: u32 = 3;
const NOTIFY: u32 = 4;
const RESET: u32 = 5;

/// Command options: signal the connection's event when the result is ready;
/// give out converted frames without waiting for a whole output; (with a
/// reset) reset the decoder only.
const SIGNAL: u32 = 1;
const FLUSH: u32 = 2;
const RESET_DECODER: u32 = 4;
/// Connect options.
const DEINTERLEAVED_INPUT: u32 = 2;
const DEINTERLEAVED_OUTPUT: u32 = 4;
const RESULT_EVENT: u32 = 8;

/// The longest Opus packet duration at 48 kHz (120 ms).
const MAX_FRAMES: usize = 5760;

#[repr(C)]
pub struct ConnectInput {
    process: u32,
    streams: u32,
    commands_per_stream: u32,
    memory: u32,
    frames_per_output: u32,
    options: u32,
}

#[repr(C)]
pub struct ConnectOutput {
    memory: *mut c_void,
    result_event: HANDLE,
}

/// What every command starts with, and what its result echoes.
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct CommandId {
    kind: u32,
    stream: u32,
    sequence: u32,
    options: u32,
    context: u64,
}

#[repr(C, packed)]
struct Activate {
    id: CommandId,
    channels: u32,
    init_length: u32,
    init: *const c_void,
    start_pitch: f32,
    processing_length: u32,
    processing: *mut c_void,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Process {
    id: CommandId,
    pitch_ramp: f32,
    target_pitch: f32,
    first_frame: u32,
    frame_count: u32,
    input_length: u32,
    input: *const u8,
    output_length: u32,
    output: *mut u8,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct ApuResult {
    id: CommandId,
    state: u32,
    state_data: u64,
    usec: u64,
    error: HRESULT,
    frames: u32,
    output_length: u32,
    output: *mut u8,
    pitch: f32,
    input_length: u32,
    input: *const u8,
}

// SAFETY: the raw pointers are title addresses carried through, never
// dereferenced after the result is made.
unsafe impl Send for ApuResult {}

pub struct Connection {
    memory: *mut u8,
    layout: Layout,
    per_stream: u32,
    asynchronous: bool,
    #[cfg(test)]
    test_workers: Option<Workers<Job>>,
    #[cfg(test)]
    disconnect_entered: Option<std::sync::mpsc::SyncSender<()>>,
    shared: Arc<Shared>,
    state: Mutex<State>,
}

struct Shared {
    event: usize,
    options: u32,
    /// `XApuProcessType`, and the frames of each converted output.
    process: u32,
    chunk: usize,
    streams: Vec<Mutex<Option<Stream>>>,
    /// At most one connection's worth of streams per channel count.
    /// Each stream owns one allocation of its actual processing kind. Buckets
    /// never grow on deactivate and avoid a linear search on activate.
    spare: [Mutex<Vec<Stream>>; 2],
    /// Commands queued and not yet run: disconnecting waits for them.
    in_flight: AtomicU32,
    /// Signalled results done and not yet dequeued (LarpCity #3858).
    owed: AtomicU32,
}

struct State {
    /// Results not yet dequeued, per stream.
    queued: Vec<u32>,
    results: VecDeque<Arc<Slot>>,
    commands: u32,
    dequeued: u32,
}

struct Slot {
    signal: bool,
    done: AtomicBool,
    result: UnsafeCell<ApuResult>,
}

// SAFETY: enqueue initializes a fresh slot and gives exactly one non-Clone
// Job to run_job (inline fallback only receives an unsent job). Only that job
// accesses result until it publishes done with Release, including on command
// failure or caught panic. The queue reads only after an Acquire of true and
// pops once under the state lock. Slots are never reset. Counting, dropping
// a job and disconnecting never read the cell; each owner keeps an Arc alive.
unsafe impl Sync for Slot {}

impl Slot {
    fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
}

enum Command {
    Activate { channels: u32, start_pitch: f32 },
    Deactivate,
    Reset { decoder_only: bool },
    Notify,
    Process(Process),
}

struct Job {
    shared: Arc<Shared>,
    stream: usize,
    signal: bool,
    wake_owed: bool,
    command: Command,
    slot: Arc<Slot>,
}

// SAFETY: `Process` carries title buffer addresses in connection memory, which
// lives until disconnect drains `shared.in_flight` to zero.
unsafe impl Send for Job {}

fn asynchronous_value(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_AUDIO_ASYNC", value).unwrap_or(false)
}

#[cfg(test)]
#[test]
fn async_audio_requires_an_explicit_on_word() {
    for value in [None, Some(""), Some("bad"), Some("0"), Some("off"), Some("false"), Some("no"), Some("\"0\"")] {
        assert!(!asynchronous_value(value.map(std::ffi::OsStr::new)));
    }
    for value in ["1", "on", "TRUE", "yes", " \"1\" "] {
        assert!(asynchronous_value(Some(std::ffi::OsStr::new(value))));
    }
}

/// `LARP_AUDIO_ASYNC` (default off): run Opus decode/convert and DSP convolution
/// (`dsp.rs`) on dedicated high-priority threads off the title's audio thread.
pub(crate) fn asynchronous() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = !cfg!(test) && asynchronous_value(std::env::var_os("LARP_AUDIO_ASYNC").as_deref());
        tracing::info!(
            on,
            "audio: Opus decode and DSP convolution on dedicated threads (LARP_AUDIO_ASYNC)"
        );
        on
    })
}

fn workers() -> &'static Workers<Job> {
    static WORKERS: OnceLock<Workers<Job>> = OnceLock::new();
    WORKERS.get_or_init(|| Workers::new(Pool::Apu, run_job))
}

thread_local! {
    static PCM: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
}

fn lock(c: &Connection) -> std::sync::MutexGuard<'_, State> {
    c.state.lock().unwrap_or_else(|e| e.into_inner())
}

pub extern "system" fn XApuConnect(
    input: *const ConnectInput,
    output: *mut ConnectOutput,
    handle: *mut *mut Connection,
) -> HRESULT {
    if input.is_null() || output.is_null() || handle.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null.
    let input = unsafe { &*input };
    if !(1..=500).contains(&input.streams)
        || !(1..=16).contains(&input.commands_per_stream)
        || input.memory == 0
    {
        return E_INVALIDARG;
    }
    // Converted outputs come in one of these sizes; decoding alone has none.
    match (input.process, input.frames_per_output) {
        (DECODE_OPUS, 0) => {}
        (DECODE_CONVERT_OPUS | CONVERT_PCM, 256 | 480 | 512 | 960 | 1024) => {}
        (DECODE_OPUS | DECODE_CONVERT_OPUS | CONVERT_PCM, _) => return E_INVALIDARG,
        (process, _) => {
            tracing::warn!(process, "audio decoder: unknown processing kind");
            return E_NOTIMPL;
        }
    }
    let Ok(layout) = Layout::from_size_align(input.memory as usize, 16) else {
        return E_INVALIDARG;
    };
    // SAFETY: non-zero size.
    let memory = unsafe { std::alloc::alloc_zeroed(layout) };
    if memory.is_null() {
        return E_OUTOFMEMORY;
    }
    let event = if input.options & RESULT_EVENT != 0 {
        // SAFETY: plain auto-reset event, no name.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            // SAFETY: allocated above with `layout`.
            unsafe { std::alloc::dealloc(memory, layout) };
            return E_OUTOFMEMORY;
        }
        event
    } else {
        std::ptr::null_mut()
    };
    let streams = input.streams as usize;
    tracing::info!(
        streams,
        memory = input.memory,
        options = input.options,
        "audio decoder connected"
    );
    let connection = Box::new(Connection {
        memory,
        layout,
        per_stream: input.commands_per_stream,
        asynchronous: asynchronous(),
        #[cfg(test)]
        test_workers: None,
        #[cfg(test)]
        disconnect_entered: None,
        shared: Arc::new(Shared {
            event: event as usize,
            options: input.options,
            process: input.process,
            chunk: input.frames_per_output as usize,
            streams: (0..streams).map(|_| Mutex::new(None)).collect(),
            spare: std::array::from_fn(|_| Mutex::new(Vec::with_capacity(streams))),
            in_flight: AtomicU32::new(0),
            owed: AtomicU32::new(0),
        }),
        state: Mutex::new(State {
            queued: vec![0; streams],
            results: VecDeque::with_capacity(streams * input.commands_per_stream as usize),
            commands: 0,
            dequeued: 0,
        }),
    });
    // SAFETY: checked non-null.
    unsafe {
        output.write(ConnectOutput {
            memory: memory.cast(),
            result_event: event,
        });
        handle.write(Box::into_raw(connection));
    }
    S_OK
}

pub extern "system" fn XApuDisconnect(handle: *mut Connection) -> HRESULT {
    if handle.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: made by `XApuConnect`; disconnected once.
    let connection = unsafe { Box::from_raw(handle) };
    super::dsp::wait_until_none(
        &connection.shared.in_flight, "audio decoder: disconnect",
        #[cfg(test)]
        || {
            if let Some(entered) = &connection.disconnect_entered {
                let _ = entered.try_send(());
            }
        },
    );
    if connection.shared.event != 0 {
        // SAFETY: our event, closed only once `in_flight` reaches zero.
        unsafe { CloseHandle(connection.shared.event as HANDLE) };
    }
    // SAFETY: allocated in `XApuConnect` with this layout.
    unsafe { std::alloc::dealloc(connection.memory, connection.layout) };
    S_OK
}

pub extern "system" fn XApuEnqueueCommand(
    handle: *mut Connection,
    command: *const CommandId,
    total: *mut u32,
) -> HRESULT {
    if handle.is_null() || command.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a connection from `XApuConnect`; every command starts with an id.
    let (connection, id) = unsafe { (&*handle, command.read_unaligned()) };
    let stream = id.stream as usize;
    if stream >= connection.shared.streams.len() {
        return INVALID_STREAM;
    }
    let parse = || Some(match id.kind {
        ACTIVATE => {
            // SAFETY: an activate command is this struct.
            let activate = unsafe { command.cast::<Activate>().read_unaligned() };
            Command::Activate {
                channels: activate.channels,
                start_pitch: activate.start_pitch,
            }
        }
        DEACTIVATE => Command::Deactivate,
        RESET => Command::Reset { decoder_only: id.options & RESET_DECODER != 0 },
        NOTIFY => Command::Notify,
        PROCESS => {
            // SAFETY: a process command is this struct.
            let cmd = unsafe { command.cast::<Process>().read_unaligned() };
            Command::Process(cmd)
        }
        _ => return None,
    });
    enqueue(connection, id, parse, |commands, job| {
        if !total.is_null() {
            // SAFETY: optional out parameter.
            unsafe { total.write(commands) };
        }
        if connection.asynchronous {
            #[cfg(test)]
            let pool = connection.test_workers.as_ref().unwrap_or_else(|| workers());
            #[cfg(not(test))]
            let pool = workers();
            if let Err(job) = pool.send(stream, job) {
                run_job(job);
            }
        } else {
            run_job(job);
        }
    })
}

fn enqueue(
    connection: &Connection,
    id: CommandId,
    parse: impl FnOnce() -> Option<Command>,
    dispatch: impl FnOnce(u32, Job),
) -> HRESULT {
    let stream = id.stream as usize;
    let mut state = lock(connection);
    // A full stream refuses even an unknown command before reading its payload.
    if state.queued[stream] >= connection.per_stream {
        return QUEUE_FULL;
    }
    let Some(command) = parse() else {
        return INVALID_COMMAND;
    };
    let signal = id.options & SIGNAL != 0;
    let slot = Arc::new(Slot {
        signal,
        done: AtomicBool::new(false),
        result: UnsafeCell::new(ApuResult {
            id,
            state: 0,
            state_data: 0,
            usec: 0,
            error: S_OK,
            frames: 0,
            output_length: 0,
            output: std::ptr::null_mut(),
            pitch: 1.0,
            input_length: 0,
            input: std::ptr::null(),
        }),
    });
    state.queued[stream] += 1;
    state.commands = state.commands.wrapping_add(1);
    state.results.push_back(Arc::clone(&slot));
    connection.shared.in_flight.fetch_add(1, Ordering::AcqRel);
    let job = Job {
        shared: Arc::clone(&connection.shared),
        stream,
        signal,
        wake_owed: connection.asynchronous,
        command,
        slot,
    };
    // Keep result reservation and dispatch in the same critical section
    // (LarpCity #3858). Otherwise another producer can send a packet before
    // its stream's activation. The FIFO is unbounded and run_job never locks state.
    dispatch(state.commands, job);
    drop(state);
    S_OK
}

fn run_job(job: Job) {
    let processing = matches!(&job.command, Command::Process(_));
    let started = (processing && super::audio::diagnostics_enabled()).then(Instant::now);
    let Job { shared, stream, signal, wake_owed, command, slot } = job;
    // SAFETY: this job owns the unpublished result (see Slot).
    let before = unsafe { slot.result.get().read() };
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        execute(&shared, stream, command, before)
    }));
    let (result, _log_frames) = ran.unwrap_or_else(|_| {
        tracing::error!(stream, "audio decoder: a command panicked; stream deactivated");
        *shared.streams[stream].lock().unwrap_or_else(|e| e.into_inner()) = None;
        (ApuResult { error: E_FAIL, ..before }, Some(None))
    });
    report(&result.id, shared.process, &result);
    #[cfg(feature = "diagnostics")]
    if let Some(frames) = _log_frames {
        opus_log(Arc::as_ptr(&shared) as usize, stream, frames);
    }
    // SAFETY: final access by the sole producer, before publishing done.
    unsafe { slot.result.get().write(result) };
    if signal {
        shared.owed.fetch_add(1, Ordering::AcqRel);
    }
    slot.done.store(true, Ordering::Release);
    // Order the ready store against a signalling worker's increment on
    // the same counter. Either we see its debt and relay the wake, or
    // its AcqRel increment acquires our publication before it signals.
    if shared.event != 0 && (signal || (wake_owed && shared.owed.fetch_add(0, Ordering::AcqRel) != 0)) {
        // SAFETY: our event, closed only once `in_flight` reaches zero.
        unsafe { SetEvent(shared.event as HANDLE) };
    }
    // The asynchronous pool already owns its Windows audio placement.
    // Feeder recognition remains active even when passive reports are off.
    if processing && !wake_owed && produced_audio(result.id.kind, result.error, result.frames) {
        super::audio::processing_thread_seen();
    }
    if let Some(started) = started {
        let completed = Instant::now();
        processing_report(started, completed, shared.process, result.error, result.frames);
    }
    shared.in_flight.fetch_sub(1, Ordering::AcqRel);
}

fn execute(
    shared: &Shared,
    stream: usize,
    command: Command,
    before: ApuResult,
) -> (ApuResult, Option<Option<u32>>) {
    let mut result = before;
    let mut log_frames = None;
    let mut slot = shared.streams[stream].lock().unwrap_or_else(|e| e.into_inner());
    match command {
        Command::Activate { channels, start_pitch } => {
            tracing::debug!(stream, channels, process = shared.process, "audio stream activated");
            result.error = if slot.is_some() {
                ALREADY_ACTIVE
            } else if !(1..=2).contains(&channels) {
                E_INVALIDARG
            } else if let Some(mut kept) = shared.spare[channels as usize - 1]
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop()
            {
                kept.restart(start_pitch);
                *slot = Some(kept);
                S_OK
            } else {
                match Stream::new(shared.process, channels, start_pitch) {
                    Some(s) => {
                        *slot = Some(s);
                        S_OK
                    }
                    None => {
                        tracing::warn!(stream, channels, process = shared.process, "audio decoder: a stream of these channels is not taken");
                        E_INVALIDARG
                    }
                }
            };
        }
        Command::Deactivate => {
            if let Some(kept) = slot.take() {
                let mut bucket = shared.spare[kept.channels() - 1]
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                debug_assert!(bucket.len() < bucket.capacity());
                bucket.push(kept);
            }
            log_frames = Some(None);
        }
        Command::Reset { decoder_only } => {
            if let Some(s) = slot.as_mut() {
                s.reset(decoder_only);
            }
        }
        Command::Notify => {}
        Command::Process(command) => {
            match slot.as_mut() {
                Some(Stream::Decode(d)) => {
                    PCM.with_borrow_mut(|pcm| {
                        let needed = MAX_FRAMES * d.channels();
                        if pcm.len() < needed {
                            pcm.resize(needed, 0.0);
                        }
                        process(d, shared.options, &command, pcm, &mut result);
                    });
                }
                Some(s) => {
                    PCM.with_borrow_mut(|pcm| {
                        if shared.process != CONVERT_PCM {
                            let needed = MAX_FRAMES * 2;
                            if pcm.len() < needed {
                                pcm.resize(needed, 0.0);
                            }
                        }
                        s.convert(shared, &command, pcm, &mut result);
                    });
                }
                None => result.error = INVALID_STREAM,
            }
            log_frames = Some(Some(result.frames));
        }
    }
    (result, log_frames)
}

fn produced_audio(kind: u32, error: HRESULT, frames: u32) -> bool {
    kind == PROCESS && error == S_OK && frames > 0
}

#[derive(Default)]
struct ProcessingCounts {
    commands: u64,
    frames: u64,
    empty: u64,
    errors: u64,
    max_command_us: u64,
    max_gap_us: u64,
}

impl ProcessingCounts {
    fn record(&mut self, command_us: u64, gap_us: u64, error: HRESULT, frames: u32) {
        self.commands = self.commands.saturating_add(1);
        self.frames = self.frames.saturating_add(u64::from(frames));
        self.empty = self.empty.saturating_add(u64::from(error == S_OK && frames == 0));
        self.errors = self.errors.saturating_add(u64::from(error != S_OK));
        self.max_command_us = self.max_command_us.max(command_us);
        self.max_gap_us = self.max_gap_us.max(gap_us);
    }
}

struct ProcessingReport {
    since: Instant,
    previous: Instant,
    counts: ProcessingCounts,
}

/// Per-thread command timing, not an endpoint-underrun counter. Empty output
/// can legitimately mean the converter is waiting for a complete chunk.
fn processing_report(started: Instant, now: Instant, process: u32, error: HRESULT, frames: u32) {
    thread_local! {
        static REPORT: std::cell::RefCell<Option<ProcessingReport>> = const { std::cell::RefCell::new(None) };
    }
    let micros = |duration: std::time::Duration| u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
    let _ = REPORT.try_with(|slot| {
        let mut slot = slot.borrow_mut();
        let report = slot.get_or_insert_with(|| ProcessingReport {
            since: now, previous: started, counts: ProcessingCounts::default(),
        });
        report.counts.record(micros(now.duration_since(started)),
            micros(started.saturating_duration_since(report.previous)), error, frames);
        report.previous = started;
        if now.duration_since(report.since).as_secs() < 5 { return; }
        let counts = std::mem::take(&mut report.counts);
        report.since = now;
        #[cfg(windows)]
        // SAFETY: queries only the current thread's identity.
        let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        #[cfg(not(windows))]
        let thread = 0u32;
        tracing::info!(thread, process, commands = counts.commands, frames = counts.frames,
            empty_outputs = counts.empty, errors = counts.errors,
            max_command_us = counts.max_command_us, max_gap_us = counts.max_gap_us,
            "audio: PCM/Opus processing since last report");
    });
}

/// The first commands of each outcome are logged (CodeFloe #243: music silent while voices and
/// effects play, with nothing in the log): the first packet decoded, and the first 16 refused
/// with what they were.
fn report(id: &CommandId, process: u32, result: &ApuResult) {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    static DECODED: AtomicBool = AtomicBool::new(false);
    static REFUSED: AtomicU32 = AtomicU32::new(0);
    let (kind, stream, error) = (id.kind, id.stream, result.error);
    let (frames, bytes, input) = (result.frames, result.input_length, result.input);
    if error == S_OK {
        if kind == PROCESS && frames > 0 && !DECODED.swap(true, Ordering::Relaxed) {
            tracing::info!(process, frames, bytes, "audio decoder: first packet decoded");
        }
        return;
    }
    if REFUSED.fetch_add(1, Ordering::Relaxed) >= 16 {
        return;
    }
    let head: Vec<u8> = if input.is_null() || bytes == 0 {
        Vec::new()
    } else {
        // SAFETY: the title's input in its connection memory, as decoded above.
        unsafe { std::slice::from_raw_parts(input, (bytes as usize).min(8)) }.to_vec()
    };
    tracing::warn!(
        kind,
        stream,
        process,
        error = format_args!("{error:#x}"),
        bytes,
        head = format_args!("{head:02x?}"),
        "audio decoder: command refused (the first 16 are logged)"
    );
}

/// A connection has one processing kind. Allocate only the state that kind
/// needs, in one box, and move that box unchanged between active and spare
/// slots. In particular a PCM-only stream never reserves Opus decoder space.
enum Stream {
    Decode(Box<OpusDecoder>),
    Convert(Box<Converter>),
    DecodeConvert(Box<DecodeConverter>),
}

struct DecodeConverter {
    decoder: OpusDecoder,
    converter: Converter,
}

impl Stream {
    fn new(process: u32, channels: u32, start_pitch: f32) -> Option<Stream> {
        if !(1..=2).contains(&channels) {
            return None;
        }
        let channels = channels as usize;
        match process {
            DECODE_OPUS => Some(Self::Decode(Box::new(OpusDecoder::new(48_000, channels).ok()?))),
            DECODE_CONVERT_OPUS => Some(Self::DecodeConvert(Box::new(DecodeConverter {
                decoder: OpusDecoder::new(48_000, channels).ok()?,
                converter: Converter::new(channels, start_pitch),
            }))),
            CONVERT_PCM => Some(Self::Convert(Box::new(Converter::new(channels, start_pitch)))),
            _ => None,
        }
    }

    fn channels(&self) -> usize {
        match self {
            Self::Decode(decoder) => decoder.channels(),
            Self::Convert(converter) => converter.channels,
            Self::DecodeConvert(stream) => stream.decoder.channels(),
        }
    }

    /// The two independent parts, borrowed together without moving storage.
    fn parts_mut(&mut self) -> (Option<&mut OpusDecoder>, Option<&mut Converter>) {
        match self {
            Self::Decode(decoder) => (Some(decoder), None),
            Self::Convert(converter) => (None, Some(converter)),
            Self::DecodeConvert(stream) => (Some(&mut stream.decoder), Some(&mut stream.converter)),
        }
    }

    /// A new activation, with no decoded history or queued converted samples.
    fn restart(&mut self, start_pitch: f32) {
        if let Some(converter) = self.parts_mut().1 {
            converter.start_pitch = Converter::initial_pitch(start_pitch);
        }
        self.reset(false);
    }

    /// Back to as activated: the decoder and the converter, or with
    /// `XApuCommandOptions::Decoder` the decoder only.
    fn reset(&mut self, decoder_only: bool) {
        let (decoder, converter) = self.parts_mut();
        if let Some(d) = decoder {
            let _ = d.reset_state();
        }
        if let Some(c) = converter
            && !decoder_only
        {
            c.reset();
        }
    }

    #[cfg(test)]
    fn allocation_address(&self) -> *const () {
        match self {
            Self::Decode(d) => (&**d as *const OpusDecoder).cast(),
            Self::Convert(c) => (&**c as *const Converter).cast(),
            Self::DecodeConvert(s) => (&**s as *const DecodeConverter).cast(),
        }
    }

    /// One command of a converting kind: its frames (an Opus packet decoded,
    /// from `first_frame` on and at most `frame_count`, or the title's float
    /// PCM) go into the converter, and a whole output of converted frames
    /// comes out once there is one (all there is, with `Flush`).
    fn convert(
        &mut self,
        connection: &Shared,
        command: &Process,
        pcm: &mut Vec<f32>,
        result: &mut ApuResult,
    ) {
        let (decoder, converter) = self.parts_mut();
        let Some(converter) = converter else {
            result.error = INVALID_STREAM;
            return;
        };
        let channels = converter.channels;
        let (input, input_length) = (command.input, command.input_length);
        let (output, output_length) = (command.output, command.output_length);
        (result.input, result.input_length, result.output) = (input, input_length, output);
        if output.is_null() || (input_length > 0 && input.is_null()) {
            result.error = E_INVALIDARG;
            return;
        }
        if input_length > 0 {
            // SAFETY: non-null `input` in the title's connection memory with `input_length > 0`.
            let bytes = unsafe { std::slice::from_raw_parts(input, input_length as usize) };
            match decoder {
                Some(decoder) => {
                    let Some(kept) = decode_into_scratch(
                        decoder,
                        bytes,
                        pcm,
                        command.first_frame,
                        command.frame_count as usize,
                    ) else {
                        result.error = BAD_PACKET;
                        return;
                    };
                    converter.input.extend_from_slice(kept);
                }
                None => {
                    let chunks = bytes.as_chunks::<4>().0;
                    let count = chunks.len() / channels;
                    if connection.options & DEINTERLEAVED_INPUT != 0 && channels == 2 {
                        converter.input.reserve(count * channels);
                        for i in 0..count {
                            converter.input.push(f32::from_le_bytes(chunks[i]));
                            converter.input.push(f32::from_le_bytes(chunks[count + i]));
                        }
                    } else {
                        append_pcm_le(&mut converter.input, &chunks[..count * channels]);
                    }
                }
            }
        }
        let total_input_frames = converter.input_frames();
        let used = converter.run(command.target_pitch, command.pitch_ramp);
        let used_here = used.min(total_input_frames);

        let chunk = connection.chunk;
        let deinterleaved = connection.options & DEINTERLEAVED_OUTPUT != 0 && channels == 2;
        let ready = converter.output.len() / channels;
        let flush = command.id.options & FLUSH != 0;
        let mut give = if ready >= chunk { chunk } else if flush { ready } else { 0 };
        // Room: a deinterleaved output has its second channel at `chunk`.
        let room = output_length as usize / 4;
        give = give.min(if deinterleaved { room.saturating_sub(chunk).min(chunk) } else { room / channels });
        let samples = give * channels;
        if deinterleaved {
            // SAFETY: inside the title's output buffer of `output_length` bytes
            // (checked against `room` above), written as bytes: it need not be aligned.
            let write = |at: usize, v: f32| unsafe {
                output.add(at * 4).cast::<[u8; 4]>().write_unaligned(v.to_le_bytes())
            };
            converter.output.range(..samples).enumerate()
                .for_each(|(i, &v)| write(i / 2 + (i % 2) * chunk, v));
        } else {
            // SAFETY: the title's writable output is separate from the host-owned queue.
            // `give` was bounded by ready frames and room, so both prefix and byte span fit.
            unsafe { write_queued_pcm_le(&converter.output, samples, output) };
        }
        converter.output.drain(..samples);
        let left = converter.output.len() / channels;
        result.frames = give as u32;
        result.output_length = match (give, deinterleaved) {
            (0, _) => 0,
            (_, true) => ((chunk + give) * 4) as u32,
            _ => (give * channels * 4) as u32,
        };
        result.pitch = converter.pitch;
        result.state = (u32::from(give > 0) * OUTPUT_READY)
            | if left >= chunk { MORE_OUTPUT_AVAILABLE } else { NEED_MORE_INPUT };
        // As u16s: converted frames kept, input frames converted by this
        // command, an internal value, input frames kept unconverted.
        let kept = converter.input_frames() as u64;
        result.state_data = (left as u64).min(0xffff) | (used_here as u64).min(0xffff) << 16 | kept.min(0xffff) << 48;
    }
}

/// Appends complete interleaved little-endian samples. The title's input can
/// be unaligned: copy its bytes into reserved, aligned f32 storage instead
/// of forming a reference to floats in the title's memory.
fn append_pcm_le(dst: &mut Vec<f32>, samples: &[[u8; 4]]) {
    if samples.is_empty() {
        return;
    }
    #[cfg(target_endian = "little")]
    {
        let start = dst.len();
        dst.reserve(samples.len());
        let spare = &mut dst.spare_capacity_mut()[..samples.len()];
        // SAFETY: reserve made room for every new sample after the initialized prefix.
        // Each f32 accepts every 32-bit pattern; little-endian byte order matches the title.
        // The input slice is disjoint from the vector's exclusive storage. Byte copies
        // impose no source alignment, and every new element is initialized before set_len.
        unsafe {
            std::ptr::copy_nonoverlapping(
                samples.as_ptr().cast::<u8>(),
                spare.as_mut_ptr().cast::<u8>(),
                size_of_val(samples),
            );
            dst.set_len(start + samples.len());
        }
    }
    #[cfg(target_endian = "big")]
    dst.extend(samples.iter().map(|sample| f32::from_le_bytes(*sample)));
}

/// Writes a contiguous span as interleaved little-endian samples, without
/// interpreting each float or requiring alignment of the title buffer.
///
/// # Safety
/// `dst` is writable for `size_of_val(samples)` bytes and disjoint from
/// the source slice. It may be unaligned or not initialized yet.
unsafe fn write_pcm_le(samples: &[f32], dst: *mut u8) {
    if samples.is_empty() {
        return;
    }
    #[cfg(target_endian = "little")]
    // SAFETY: the caller provides a disjoint byte span; all f32 bytes are initialized,
    // and their native representation on a little-endian host is the required format.
    unsafe {
        std::ptr::copy_nonoverlapping(samples.as_ptr().cast::<u8>(), dst, size_of_val(samples));
    }
    #[cfg(target_endian = "big")]
    for (i, &sample) in samples.iter().enumerate() {
        // SAFETY: each four-byte write lies within the specified span; no alignment required.
        unsafe { dst.add(i * 4).cast::<[u8; 4]>().write_unaligned(sample.to_le_bytes()) };
    }
}

/// Writes exactly the requested queue prefix in at most two contiguous spans.
/// The caller removes that prefix only after both spans have been written.
///
/// # Safety
/// `count <= queue.len()`; `dst` is writable for `count * 4` bytes,
/// disjoint from the queue, and may be unaligned.
unsafe fn write_queued_pcm_le(queue: &VecDeque<f32>, count: usize, dst: *mut u8) {
    if count == 0 {
        return;
    }
    let (first, second) = queue.as_slices();
    let first = &first[..count.min(first.len())];
    let second = &second[..count - first.len()];
    // SAFETY: the bounded spans partition the prefix and destination; the second
    // starts immediately after the first. The caller guarantees writable, disjoint bytes.
    unsafe {
        write_pcm_le(first, dst);
        write_pcm_le(second, dst.add(size_of_val(first)));
    }
}

/// `XApuStateOptions`.
const OUTPUT_READY: u32 = 1;
const NEED_MORE_INPUT: u32 = 2;
const MORE_OUTPUT_AVAILABLE: u32 = 4;

/// The pitches the converter takes (1/8 to 8/1).
const PITCHES: std::ops::RangeInclusive<f32> = 0.125..=8.0;

/// A stream's sample-rate converter: `pitch` input frames per output frame,
/// read between neighbouring input frames (linear), the pitch moving toward
/// each command's target by its ramp rate per output frame.
struct Converter {
    channels: usize,
    start_pitch: f32,
    pitch: f32,
    /// Input frames not used up yet (interleaved, starting at `input_head`),
    /// and where in them the next output frame is read.
    input: Vec<f32>,
    input_head: usize,
    pos: f64,
    /// Converted frames not given out yet (interleaved).
    output: VecDeque<f32>,
}

impl Converter {
    fn initial_pitch(pitch: f32) -> f32 {
        if pitch.is_finite() { pitch.clamp(*PITCHES.start(), *PITCHES.end()) } else { 1.0 }
    }

    fn new(channels: usize, start_pitch: f32) -> Converter {
        let start_pitch = Self::initial_pitch(start_pitch);
        Converter {
            channels,
            start_pitch,
            pitch: start_pitch,
            input: Vec::new(),
            input_head: 0,
            pos: 0.0,
            output: VecDeque::new(),
        }
    }

    fn reset(&mut self) {
        self.pitch = self.start_pitch;
        self.input.clear();
        self.input_head = 0;
        self.pos = 0.0;
        self.output.clear();
    }

    fn input_frames(&self) -> usize {
        (self.input.len() - self.input_head) / self.channels
    }

    /// Converts as far as the input reaches (an output frame needs the
    /// input frame after its position); the input frames used up.
    // shortcut: linear interpolation, not the hardware's filter.
    fn run(&mut self, target: f32, ramp: f32) -> usize {
        let channels = self.channels;
        let active = &self.input[self.input_head..];
        let frames = active.len() / channels;
        let target = if target.is_finite() { target.clamp(*PITCHES.start(), *PITCHES.end()) } else { self.pitch };
        let ramp = ramp.abs();
        // The zero-phase 1:1 span needs no per-frame pitch/cursor updates.
        // Keep its iterator expansion out of the general loop's codegen.
        if self.pitch == 1.0 && target == 1.0 && ramp == 0.0 && self.pos.to_bits() == 0 && frames > 1 {
            let used = frames - 1;
            Self::append_unity(&mut self.output, active, used * channels, channels);
            self.input_head += used * channels;
            self.compact_input();
            return used;
        }
        match channels {
            1 => Self::append_pitched::<1>(
                &mut self.output, active, frames, &mut self.pos, &mut self.pitch, target, ramp,
            ),
            2 => Self::append_pitched::<2>(
                &mut self.output, active, frames, &mut self.pos, &mut self.pitch, target, ramp,
            ),
            _ => unreachable!("a converter has one or two channels"),
        }
        let used = (self.pos as usize).min(frames);
        self.input_head += used * channels;
        self.pos -= used as f64;
        self.compact_input();
        used
    }

    // After selecting the channel count once, the interpolation loop has
    // a fixed stride and no per-frame channel-count branch. The operation
    // order, including pitch updates after each output, is unchanged.
    fn append_pitched<const CHANNELS: usize>(
        output: &mut VecDeque<f32>,
        active: &[f32],
        frames: usize,
        pos: &mut f64,
        pitch: &mut f32,
        target: f32,
        ramp: f32,
    ) {
        const CHUNK_SAMPLES: usize = 64;
        let chunk_frames: usize = CHUNK_SAMPLES / CHANNELS;
        let mut cur = *pos;
        let mut p = *pitch;
        if p == target {
            let step = f64::from(p);
            let est = if (cur as usize) + 1 < frames {
                (((frames - 1) as f64 - cur) / step).max(0.0) as usize + 1
            } else {
                0
            };
            output.reserve(est.saturating_mul(CHANNELS));
            let mut buf = [0.0f32; CHUNK_SAMPLES];
            while (cur as usize) + 1 < frames {
                let mut n = 0usize;
                while n < chunk_frames && (cur as usize) + 1 < frames {
                    let i = cur as usize;
                    let t = (cur - i as f64) as f32;
                    let base = i * CHANNELS;
                    let dst = n * CHANNELS;
                    for c in 0..CHANNELS {
                        let (a, b) = (active[base + c], active[base + CHANNELS + c]);
                        buf[dst + c] = a + (b - a) * t;
                    }
                    cur += step;
                    n += 1;
                }
                output.extend(buf[..n * CHANNELS].iter().copied());
            }
            *pos = cur;
            *pitch = p;
            return;
        }
        let mut buf = [0.0f32; CHUNK_SAMPLES];
        while (cur as usize) + 1 < frames {
            let mut n = 0usize;
            while n < chunk_frames && (cur as usize) + 1 < frames {
                let i = cur as usize;
                let t = (cur - i as f64) as f32;
                let base = i * CHANNELS;
                let dst = n * CHANNELS;
                for c in 0..CHANNELS {
                    let (a, b) = (active[base + c], active[base + CHANNELS + c]);
                    buf[dst + c] = a + (b - a) * t;
                }
                cur += f64::from(p);
                p = if ramp == 0.0 {
                    target
                } else if p < target {
                    (p + ramp).min(target)
                } else {
                    (p - ramp).max(target)
                };
                n += 1;
            }
            output.extend(buf[..n * CHANNELS].iter().copied());
        }
        *pos = cur;
        *pitch = p;
    }

    /// Retain the original interpolation expression, including its NaN and
    /// signed-zero behavior, while appending a whole span at once.
    #[inline(never)]
    fn append_unity(output: &mut VecDeque<f32>, active: &[f32], samples: usize, channels: usize) {
        output.extend(
            active[..samples]
                .iter()
                .zip(&active[channels..])
                .map(|(&a, &b)| a + (b - a) * 0.0),
        );
    }

    /// Reclaims consumed prefix without shifting on every command: clears
    /// immediately when empty, or compacts once at least half of `input` has
    /// been consumed.
    fn compact_input(&mut self) {
        if self.input_head == 0 {
            return;
        }
        let remaining = self.input.len() - self.input_head;
        if remaining == 0 {
            self.input.clear();
            self.input_head = 0;
        } else if self.input_head * 2 >= self.input.len() {
            self.input.copy_within(self.input_head.., 0);
            self.input.truncate(remaining);
            self.input_head = 0;
        }
    }
}

/// `LARP_VOICE_LOG=<ms>`: every `ms`, a line per active stream with the
/// frames decoded for it since it was activated (`None`: deactivated).
#[cfg(feature = "diagnostics")]
fn opus_log(connection_key: usize, stream: usize, frames: Option<u32>) {
    use std::collections::BTreeMap;
    use std::time::Instant;
    type Log = (Option<Instant>, BTreeMap<(usize, usize), u64>);
    static LOG: Mutex<Log> = Mutex::new((None, BTreeMap::new()));
    let Some(ms) = super::audio::voice_log_ms() else {
        return;
    };
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let key = (connection_key, stream);
    let Some(frames) = frames else {
        log.1.remove(&key);
        return;
    };
    *log.1.entry(key).or_default() += u64::from(frames);
    if log.0.is_some_and(|t| t.elapsed().as_millis() < ms) {
        return;
    }
    log.0 = Some(Instant::now());
    for (&(connection, stream), &frames) in &log.1 {
        tracing::info!(
            connection = format_args!("{connection:#x}"),
            stream,
            frames,
            "Opus stream position"
        );
    }
}

/// Decodes one Opus packet into `pcm`, returning the requested frame slice
/// (`first_frame..`, at most `max_frames` frames), or `None` on a bad packet.
fn decode_into_scratch<'a>(
    decoder: &mut OpusDecoder,
    packet: &[u8],
    pcm: &'a mut Vec<f32>,
    first_frame: u32,
    max_frames: usize,
) -> Option<&'a [f32]> {
    let channels = decoder.channels();
    let needed = MAX_FRAMES * channels;
    if pcm.len() < needed {
        pcm.resize(needed, 0.0);
    }
    let decoded = decoder.decode(packet, MAX_FRAMES, &mut pcm[..needed]).ok()?;
    let first = (first_frame as usize).min(decoded);
    let count = (decoded - first).min(max_frames);
    Some(&pcm[first * channels..(first + count) * channels])
}

/// Decodes one packet into the command's output buffer, keeping the frames
/// from `first_frame` on, at most `frame_count` of them.
fn process(
    decoder: &mut OpusDecoder,
    options: u32,
    command: &Process,
    pcm: &mut Vec<f32>,
    result: &mut ApuResult,
) {
    let channels = decoder.channels();
    let (input, input_length) = (command.input, command.input_length);
    let (output, output_length) = (command.output, command.output_length);
    result.input = input;
    result.input_length = input_length;
    result.output = output;
    if input.is_null() || output.is_null() || input_length == 0 {
        result.error = E_INVALIDARG;
        return;
    }
    // SAFETY: the title's packet in its connection memory.
    let packet = unsafe { std::slice::from_raw_parts(input, input_length as usize) };
    let max_frames = (command.frame_count as usize).min(output_length as usize / (4 * channels));
    let Some(kept) = decode_into_scratch(decoder, packet, pcm, command.first_frame, max_frames) else {
        result.error = BAD_PACKET;
        return;
    };
    let frames = kept.len() / channels;
    let bytes = kept.len() * 4;
    if bytes > 0 {
        if options & DEINTERLEAVED_OUTPUT != 0 && channels == 2 {
            // SAFETY: `output` is non-null and holds at least `bytes <= output_length` bytes;
            // writing raw bytes avoids requiring 4-byte alignment on the title's `*mut u8`.
            let out = unsafe { std::slice::from_raw_parts_mut(output, bytes) };
            let (left, right) = out.split_at_mut(frames * 4);
            let (left, _) = left.as_chunks_mut::<4>();
            let (right, _) = right.as_chunks_mut::<4>();
            for (i, frame) in kept.as_chunks::<2>().0.iter().enumerate() {
                left[i] = frame[0].to_le_bytes();
                right[i] = frame[1].to_le_bytes();
            }
        } else {
            // SAFETY: the retained decoder samples live in host scratch, separate from the
            // non-null title output. max_frames bounded the span by output_length.
            unsafe { write_pcm_le(kept, output) };
        }
    }
    result.frames = frames as u32;
    result.output_length = bytes as u32;
}

pub extern "system" fn XApuDequeueResult(handle: *mut Connection, out: *mut ApuResult) -> HRESULT {
    if handle.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a connection from `XApuConnect`.
    let connection = unsafe { &*handle };
    let mut state = lock(connection);
    if !state.results.front().is_some_and(|s| s.is_done()) {
        return PENDING_RESULTS;
    }
    let slot = state.results.pop_front().expect("checked front");
    if slot.signal {
        connection.shared.owed.fetch_sub(1, Ordering::AcqRel);
    }
    // SAFETY: is_done acquired this slot's publication under the queue lock.
    let result = unsafe { slot.result.get().read() };
    let stream = result.id.stream as usize;
    state.queued[stream] -= 1;
    state.dequeued = state.dequeued.wrapping_add(1);
    // SAFETY: the title passes room for one result.
    unsafe { out.write_unaligned(result) };
    S_OK
}

pub extern "system" fn XApuGetResultCount(handle: *mut Connection, total: *mut u32) -> u32 {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: a connection from `XApuConnect`.
    let state = lock(unsafe { &*handle });
    if !total.is_null() {
        // SAFETY: optional out parameter.
        unsafe { total.write(state.dequeued) };
    }
    state.results.iter().take_while(|s| s.is_done()).count() as u32
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "apu",
        dlls: &["xapu.dll"],
        exports: vec![
            hle_export!(XApuConnect),
            hle_export!(XApuDisconnect),
            hle_export!(XApuEnqueueCommand),
            hle_export!(XApuDequeueResult),
            hle_export!(XApuGetResultCount),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opus_pure::{Application, OpusEncoder};

    #[test]
    fn only_successful_process_output_identifies_a_pcm_feeder() {
        assert!(produced_audio(PROCESS, S_OK, 256));
        assert!(!produced_audio(PROCESS, S_OK, 0));
        assert!(!produced_audio(PROCESS, INVALID_STREAM, 256));
        for kind in [ACTIVATE, DEACTIVATE, RESET, NOTIFY] {
            assert!(!produced_audio(kind, S_OK, 256));
        }
    }

    #[test]
    fn processing_counts_distinguish_work_time_gaps_and_legitimate_empty_output() {
        let mut counts = ProcessingCounts::default();
        counts.record(200, 42_000, S_OK, 256);
        counts.record(350, 500, S_OK, 0);
        counts.record(75, 700, BAD_PACKET, 0);
        assert_eq!(counts.commands, 3);
        assert_eq!(counts.frames, 256);
        assert_eq!(counts.empty, 1);
        assert_eq!(counts.errors, 1);
        assert_eq!(counts.max_command_us, 350);
        assert_eq!(counts.max_gap_us, 42_000);
        let snapshot = std::mem::take(&mut counts);
        assert_eq!(snapshot.frames, 256);
        assert_eq!(counts.commands, 0);
        assert_eq!(counts.max_gap_us, 0);
    }

    fn id(kind: u32, stream: u32) -> CommandId {
        CommandId {
            kind,
            stream,
            sequence: 7,
            options: 0,
            context: 0x1234,
        }
    }

    fn reference_run(converter: &mut Converter, target: f32, ramp: f32) -> usize {
        let channels = converter.channels;
        let active = &converter.input[converter.input_head..];
        let frames = active.len() / channels;
        let target = if target.is_finite() { target.clamp(*PITCHES.start(), *PITCHES.end()) } else { converter.pitch };
        let ramp = ramp.abs();
        while (converter.pos as usize) + 1 < frames {
            let i = converter.pos as usize;
            let t = (converter.pos - i as f64) as f32;
            for c in 0..channels {
                let (a, b) = (active[i * channels + c], active[(i + 1) * channels + c]);
                converter.output.push_back(a + (b - a) * t);
            }
            converter.pos += f64::from(converter.pitch);
            // No ramp: straight to the target.
            converter.pitch = if ramp == 0.0 {
                target
            } else if converter.pitch < target {
                (converter.pitch + ramp).min(target)
            } else {
                (converter.pitch - ramp).max(target)
            };
        }
        let used = (converter.pos as usize).min(frames);
        converter.input_head += used * channels;
        converter.pos -= used as f64;
        converter.compact_input();
        used
    }


    /// Preserve every output bit and retained cursor across unity/pitched
    /// transitions, short commands, queue wrapping and unusual float inputs.
    #[test]
    fn unity_span_matches_general_conversion_and_retained_state() {
        for channels in [1, 2] {
            for phase in [0.0f64, -0.0, 0.5, 1.25, 7.0] {
                for start_pitch in [0.125, 0.5, 1.0, 8.0] {
                    let mut got = Converter::new(channels, start_pitch);
                    let mut expected = Converter::new(channels, start_pitch);
                    got.pos = phase;
                    expected.pos = phase;
                    let values = [0.0, -0.0, f32::from_bits(1), -f32::from_bits(1),
                        0.25, -0.75, f32::MAX, -f32::MAX, f32::INFINITY,
                        f32::NEG_INFINITY, f32::from_bits(0x7fc01234),
                        f32::from_bits(0x7f801234)];
                    for step in 0..32 {
                        let frames = [0, 1, 2, 256, 960, 1024, 3, 0][step % 8];
                        let input = (0..frames * channels).map(|i| values[(i + step) % values.len()]);
                        got.input.extend(input.clone());
                        expected.input.extend(input);
                        let (target, ramp) = match step % 8 {
                            0..=3 => (1.0, 0.0),
                            4 => (0.5, 0.0),
                            5 => (1.0, 0.125),
                            6 => (f32::NAN, 0.0),
                            _ => (1.0, f32::NAN),
                        };
                        assert_eq!(got.run(target, ramp), reference_run(&mut expected, target, ramp));
                        assert_eq!(got.pitch.to_bits(), expected.pitch.to_bits());
                        assert_eq!(got.pos.to_bits(), expected.pos.to_bits());
                        assert_eq!(got.input_frames(), expected.input_frames());
                        assert!(got.input[got.input_head..].iter().zip(&expected.input[expected.input_head..])
                            .all(|(a,b)| a.to_bits() == b.to_bits()));
                        assert_eq!(got.output.len(), expected.output.len());
                        assert!(got.output.iter().zip(&expected.output).all(|(a,b)| a.to_bits() == b.to_bits()),
                            "channels={channels} phase={phase:?} start_pitch={start_pitch} step={step}");
                        let take = if step % 3 == 0 { got.output.len() / 2 } else { got.output.len() };
                        got.output.drain(..take);
                        expected.output.drain(..take);
                        if step % 13 == 12 {
                            got.reset();
                            expected.reset();
                        }
                    }
                }
            }
        }
    }

    /// Non-unity mono and stereo runs preserve the exact sample operation
    /// order, phase and retained frames even when the pitch changes.
    #[test]
    fn pitched_spans_match_reference_across_short_inputs_and_ramps() {
        let values = [
            0.0, -0.0, f32::from_bits(1), -f32::from_bits(1), 0.25, -0.75,
            f32::MAX, -f32::MAX, f32::INFINITY, f32::NEG_INFINITY,
            f32::from_bits(0x7fc01234), f32::from_bits(0x7f801234),
        ];
        for channels in [1, 2] {
            for start in [0.125, 0.5, 0.75, 1.25, 2.0, 8.0] {
                for phase in [0.25, 0.999_999_94, 1.25, 7.0] {
                    let mut got = Converter::new(channels, start);
                    let mut reference = Converter::new(channels, start);
                    got.pos = phase;
                    reference.pos = phase;
                    for step in 0..36 {
                        let frames = [0, 1, 2, 256, 960, 1024, 3, 0, 15][step % 9];
                        let input = (0..frames * channels).map(|i| values[(i + step) % values.len()]);
                        got.input.extend(input.clone());
                        reference.input.extend(input);
                        let (target, ramp) = match step % 9 {
                            0..=2 => (0.75, 0.0),
                            3 => (1.25, 0.0),
                            4 => (0.125, 0.0),
                            5 => (8.0, -0.125),
                            6 => (f32::NAN, 0.0),
                            7 => (1.0, f32::NAN),
                            _ => (2.0, f32::INFINITY),
                        };
                        assert_eq!(got.run(target, ramp), reference_run(&mut reference, target, ramp));
                        assert_eq!(got.pos.to_bits(), reference.pos.to_bits());
                        assert_eq!(got.pitch.to_bits(), reference.pitch.to_bits());
                        assert_eq!(got.input_head, reference.input_head);
                        assert_eq!(got.input_frames(), reference.input_frames());
                        assert!(got.input[got.input_head..].iter().zip(&reference.input[reference.input_head..])
                            .all(|(a, b)| a.to_bits() == b.to_bits()));
                        assert_eq!(got.output.len(), reference.output.len());
                        assert!(got.output.iter().zip(&reference.output).all(|(a, b)| a.to_bits() == b.to_bits()),
                            "channels={channels} start={start} phase={phase} step={step}");
                        let take = if step % 3 == 0 { got.output.len() / 2 } else { got.output.len() };
                        got.output.drain(..take);
                        reference.output.drain(..take);
                        if step % 13 == 12 {
                            got.reset();
                            reference.reset();
                        }
                    }
                }
            }
        }
    }

    /// Compare the general resampler with the old dynamic channel loop.
    /// `cargo test --release -p larp-hle --lib pitched_converter_throughput -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn pitched_converter_throughput() {
        use std::{hint::black_box, time::Instant};
        const COMMANDS: usize = 256;
        const ROUNDS: usize = 9;
        for channels in [1, 2] {
            for frames in [256, 960] {
                let data: Vec<f32> = (0..frames * channels)
                    .map(|i| (i as f32 * 0.043).sin() * 0.7)
                    .collect();
                for (start, target, ramp) in [
                    (0.75, 0.75, 0.0), (1.25, 1.25, 0.0), (0.5, 1.75, 0.0005),
                    (0.125, 0.125, 0.0), (2.0, 2.0, 0.0),
                ] {
                    let mut converters = [Converter::new(channels, start), Converter::new(channels, start)];
                    let mut times = Vec::new();
                    for pass in 0..ROUNDS {
                        let mut elapsed = [0; 2];
                        let mut used = [0; 2];
                        for variant in [pass % 2, 1 - pass % 2] {
                            let converter = &mut converters[variant];
                            converter.reset();
                            let began = Instant::now();
                            for command in 0..COMMANDS {
                                let target = if ramp > 0.0 && command % 4 == 0 { start } else { target };
                                converter.input.extend_from_slice(black_box(&data));
                                used[variant] += if variant == 0 {
                                    reference_run(converter, black_box(target), black_box(ramp))
                                } else {
                                    converter.run(black_box(target), black_box(ramp))
                                };
                                black_box(&converter.output);
                                converter.output.clear();
                            }
                            elapsed[variant] = began.elapsed().as_nanos() / COMMANDS as u128;
                        }
                        assert_eq!(used[0], used[1], "the same input frames must be consumed");
                        if pass > 0 {
                            times.push(elapsed);
                        }
                    }
                    println!("channels={channels} frames={frames} start={start} target={target} ramp={ramp} ns/command {times:?}");
                }
            }
        }
    }

    #[test]
    fn the_converter_follows_its_pitch() {
        // Pitch 1: the input as it is (behind by the one frame it needs).
        let mut c = Converter::new(1, 1.0);
        c.input.extend((0..100).map(|i| i as f32));
        assert_eq!(c.run(1.0, 0.0), 99);
        assert_eq!(c.output.iter().copied().collect::<Vec<_>>(), (0..99).map(|i| i as f32).collect::<Vec<_>>());
        // Pitch 2: every other frame; half as many.
        let mut c = Converter::new(2, 2.0);
        c.input.extend((0..200).flat_map(|i| [i as f32, -(i as f32)]));
        c.run(2.0, 0.0);
        assert_eq!(c.output.len() / 2, 100);
        assert_eq!((c.output[2], c.output[3]), (2.0, -2.0));
        // Pitch 0.5: between frames, twice as many.
        let mut c = Converter::new(1, 0.5);
        c.input.extend([0.0, 1.0, 2.0]);
        c.run(0.5, 0.0);
        assert_eq!(c.output.iter().copied().collect::<Vec<_>>(), [0.0, 0.5, 1.0, 1.5]);
        // A ramp moves the pitch by its rate per output frame, up to the target.
        let mut c = Converter::new(1, 1.0);
        c.input.extend(std::iter::repeat_n(0.0, 50));
        c.run(1.5, 0.01);
        assert!((c.pitch - 1.4).abs() < 0.02 || c.pitch == 1.5, "{}", c.pitch);
        c.input.extend(std::iter::repeat_n(0.0, 500));
        c.run(1.5, 0.01);
        assert_eq!(c.pitch, 1.5);
        // Pitches outside 1/8 to 8 are taken to the nearest.
        assert_eq!(Converter::new(1, 20.0).pitch, 8.0);
    }

    fn connect(process: u32, chunk: u32, options: u32) -> (*mut Connection, *mut u8) {
        connect_slots(process, chunk, options, 2)
    }

    fn connect_slots(process: u32, chunk: u32, options: u32, streams: u32) -> (*mut Connection, *mut u8) {
        let input = ConnectInput { process, streams, commands_per_stream: 4, memory: 0x4_0000, frames_per_output: chunk, options };
        let mut output = ConnectOutput { memory: std::ptr::null_mut(), result_event: std::ptr::null_mut() };
        let mut handle = std::ptr::null_mut();
        assert_eq!(XApuConnect(&input, &mut output, &mut handle), S_OK);
        (handle, output.memory.cast())
    }

    #[test]
    fn full_stream_refuses_before_parsing_the_command() {
        let (handle, _) = connect(DECODE_OPUS, 0, 0);
        let mut total = 0;
        for _ in 0..4 {
            assert_eq!(XApuEnqueueCommand(handle, &id(NOTIFY, 0), &mut total), S_OK);
        }
        let unknown = id(u32::MAX, 0);
        assert_eq!(XApuEnqueueCommand(handle, &unknown, &mut total), QUEUE_FULL);
        let mut result = std::mem::MaybeUninit::uninit();
        assert_eq!(XApuDequeueResult(handle, result.as_mut_ptr()), S_OK);
        assert_eq!(XApuEnqueueCommand(handle, &unknown, &mut total), INVALID_COMMAND);
        assert_eq!(total, 4);
        assert_eq!(XApuGetResultCount(handle, std::ptr::null_mut()), 3);
        assert_eq!(XApuDisconnect(handle), S_OK);
    }

    fn run(handle: *mut Connection, command: *const CommandId) -> ApuResult {
        assert_eq!(XApuEnqueueCommand(handle, command, std::ptr::null_mut()), S_OK);
        let mut result = std::mem::MaybeUninit::<ApuResult>::zeroed();
        assert_eq!(XApuDequeueResult(handle, result.as_mut_ptr()), S_OK);
        // SAFETY: written above.
        unsafe { result.assume_init() }
    }

    fn activate(stream: u32, channels: u32, pitch: f32) -> Activate {
        Activate {
            id: id(ACTIVATE, stream),
            channels,
            init_length: 0,
            init: std::ptr::null(),
            start_pitch: pitch,
            processing_length: 0,
            processing: std::ptr::null_mut(),
        }
    }

    /// Float PCM converted at pitch 1 comes out in whole outputs of the
    /// connection's size, the rest kept; `Flush` gives out what there is.
    #[test]
    fn pcm_converts_in_whole_outputs() {
        // A converting kind needs an output size; decoding alone has none.
        let bad = ConnectInput { process: CONVERT_PCM, streams: 1, commands_per_stream: 1, memory: 0x1000, frames_per_output: 300, options: 0 };
        let mut out = ConnectOutput { memory: std::ptr::null_mut(), result_event: std::ptr::null_mut() };
        let mut h = std::ptr::null_mut();
        assert_eq!(XApuConnect(&bad, &mut out, &mut h), E_INVALIDARG);

        for deinterleaved in [false, true] {
            PCM.with_borrow_mut(|p| *p = Vec::new());
            let options = if deinterleaved { DEINTERLEAVED_OUTPUT } else { 0 };
            let (handle, base) = connect(CONVERT_PCM, 256, options);
            let start = activate(0, 2, 1.0);
            let error = run(handle, (&raw const start).cast()).error;
            assert_eq!(error, S_OK);
            // 200 stereo frames: left counts up, right down.
            let frames = 200usize;
            let samples: Vec<f32> = (0..frames).flat_map(|i| [i as f32, -(i as f32)]).collect();
            // SAFETY: inside the connection memory.
            unsafe { std::ptr::copy_nonoverlapping(samples.as_ptr().cast::<u8>(), base, samples.len() * 4) };
            let mut command = Process {
                id: id(PROCESS, 0),
                pitch_ramp: 0.0,
                target_pitch: 1.0,
                first_frame: 0,
                frame_count: frames as u32,
                input_length: (samples.len() * 4) as u32,
                input: base,
                output_length: 256 * 2 * 4,
                output: base.wrapping_add(0x1_0000),
            };
            // 199 converted: less than an output, kept.
            let first = run(handle, (&raw const command).cast());
            let (error, given, state, data) = (first.error, first.frames, first.state, first.state_data);
            assert_eq!((error, given, state & NEED_MORE_INPUT), (S_OK, 0, NEED_MORE_INPUT));
            assert_eq!(data & 0xffff, 199, "converted and kept");
            // 399 converted: one output of 256 frames, 143 kept.
            let second = run(handle, (&raw const command).cast());
            let (given, state, data) = (second.frames, second.state, second.state_data);
            assert_eq!((given, state & OUTPUT_READY), (256, OUTPUT_READY));
            assert_eq!(data & 0xffff, 143);
            let frame = |i: usize| {
                // SAFETY: the full output initialized all 512 samples. Borrow only between commands.
                let pcm = unsafe { std::slice::from_raw_parts(base.wrapping_add(0x1_0000).cast::<f32>(), 512) };
                if deinterleaved { (pcm[i], pcm[256 + i]) } else { (pcm[2 * i], pcm[2 * i + 1]) }
            };
            for i in [0, 1, 199, 200, 255] {
                assert_eq!(frame(i), ((i % 200) as f32, -((i % 200) as f32)), "frame {i}");
            }
            // Flush: the 143 kept (and what this command adds) at once.
            command.id.options = FLUSH;
            command.input_length = 0;
            let flushed = run(handle, (&raw const command).cast());
            let (given, bytes) = (flushed.frames, flushed.output_length);
            assert_eq!((given, bytes), (143, 4 * if deinterleaved { 256 + 143 } else { 2 * 143 }));
            assert_eq!(frame(0), (56.0, -56.0));
            assert_eq!(frame(142), (198.0, -198.0));
            assert_eq!(
                PCM.with_borrow(|p| p.capacity()),
                0,
                "PCM processing never allocates decode scratch"
            );
            assert_eq!(XApuDisconnect(handle), S_OK);
        }
    }

    /// The byte transport must not alter NaN payloads, signed zero, subnormals
    /// or an already buffered prefix; neither title pointer needs float alignment.
    #[test]
    fn interleaved_pcm_byte_spans_preserve_exact_bits() {
        let bits = [
            0u32, 0x80000000, 1, 0x80000001, 0x7f800000, 0xff800000,
            0x7fc01234, 0x7f801234, 0xffc05678, 0x3f800000, 0xdeadbeef,
        ];
        let bytes: Vec<u8> = std::iter::once(0xa5)
            .chain(bits.iter().flat_map(|b| b.to_le_bytes()))
            .chain([0x5a]).collect();
        let samples = bytes[1..bytes.len() - 1].as_chunks::<4>().0;
        let mut dst = Vec::with_capacity(bits.len() + 2);
        dst.push(f32::from_bits(0x12345678));
        let capacity = dst.capacity();
        let pointer = dst.as_ptr();
        append_pcm_le(&mut dst, samples);
        assert_eq!(dst.capacity(), capacity);
        assert_eq!(dst.as_ptr(), pointer);
        assert_eq!(dst.iter().map(|f| f.to_bits()).collect::<Vec<_>>(),
            std::iter::once(0x12345678).chain(bits).collect::<Vec<_>>());
        append_pcm_le(&mut dst, &[]);
        assert_eq!(dst.len(), bits.len() + 1);

        // Force a physical wrap without reallocation, then exercise prefixes on
        // either side of the wrap and across it, including an empty prefix.
        let mut queue = VecDeque::with_capacity(8);
        let capacity = queue.capacity();
        queue.extend((0..capacity).map(|i| f32::from_bits(bits[i % bits.len()])));
        queue.drain(..capacity - 2);
        queue.extend(bits[4..8].iter().map(|&b| f32::from_bits(b)));
        let (first, second) = queue.as_slices();
        assert!(!first.is_empty() && !second.is_empty(), "fixture must wrap");
        assert_eq!(queue.capacity(), capacity);
        let oracle: Vec<u8> = queue.iter().flat_map(|f| f.to_le_bytes()).collect();
        for count in 0..=queue.len() {
            let mut out = vec![0x5au8; oracle.len() + 3];
            // SAFETY: exactly count*4 bytes fit in out starting one byte past its
            // beginning; queue occupies a distinct allocation.
            unsafe { write_queued_pcm_le(&queue, count, out.as_mut_ptr().add(1)) };
            assert_eq!(out[0], 0x5a);
            assert_eq!(&out[1..1 + count * 4], &oracle[..count * 4]);
            assert!(out[1 + count * 4..].iter().all(|&b| b == 0x5a));
            assert_eq!(queue.len(), oracle.len() / 4);
        }
        let mut out = vec![0x5au8; bits.len() * 4 + 2];
        // SAFETY: distinct valid source and destination, with one-byte guards.
        unsafe { write_pcm_le(&dst[1..], out.as_mut_ptr().add(1)) };
        assert_eq!(&out[1..out.len() - 1], &bytes[1..bytes.len() - 1]);
        assert_eq!((out[0], out[out.len() - 1]), (0x5a, 0x5a));
    }

    /// Drive the real PCM command path using disjoint but deliberately unaligned
    /// title spans. Compare command accounting and bytes with the old interpolation
    /// and scalar serializer, with truncated frames/tails and output room limits.
    #[test]
    fn interleaved_pcm_commands_match_scalar_reference_with_short_buffers() {
        const CHUNK: usize = 256;
        let cases = [
            (130, 256, false, 1.0, 0.0),
            (200, 180, false, 1.0, 0.0),
            (0, 128, true, 1.0, 0.0),
            (513, 255, false, 0.75, 0.0),
            (0, 17, true, 1.25, 0.01),
            (12, 0, true, 1.0, 0.0),
            (0, 256, true, 1.0, 0.0),
            (0, 256, true, 1.0, 0.0),
        ];
        for channels in [1usize, 2] {
            let (handle, base) = connect(CONVERT_PCM, CHUNK as u32, 0);
            let start = activate(0, channels as u32, 1.0);
            assert_eq!({ run(handle, (&raw const start).cast()).error }, S_OK);
            let mut reference = Converter::new(channels, 1.0);
            for (step, (frames, room, flush, pitch, ramp)) in cases.into_iter().enumerate() {
                let samples: Vec<f32> = (0..frames * channels)
                    .map(|i| ((i + step * 19) as f32 * 0.03125) - 8.0).collect();
                let mut input: Vec<u8> = samples.iter().flat_map(|f| f.to_le_bytes()).collect();
                if frames > 0 {
                    if channels == 2 { input.extend_from_slice(&0xdeadbeefu32.to_le_bytes()); }
                    input.extend_from_slice(&[0x12, 0x34, 0x56]);
                }
                let input_length = input.len() as u32;
                let output_length = (room * channels * 4 + 3) as u32;
                let out_bytes = output_length as usize;
                // SAFETY: the two disjoint spans including guards lie well inside the
                // connection's 256 KiB memory. Initialize output before the command.
                unsafe {
                    std::ptr::copy_nonoverlapping(input.as_ptr(), base.add(1), input.len());
                    base.add(0x10000).write_bytes(0x5a, out_bytes + 2);
                }
                let command = Process {
                    id: CommandId { options: if flush { FLUSH } else { 0 }, ..id(PROCESS, 0) },
                    pitch_ramp: ramp,
                    target_pitch: pitch,
                    first_frame: 0,
                    frame_count: frames as u32,
                    input_length,
                    input: base.wrapping_add(1),
                    output_length,
                    output: base.wrapping_add(0x10001),
                };
                reference.input.extend_from_slice(&samples);
                let total = reference.input_frames();
                let used = reference_run(&mut reference, pitch, ramp).min(total);
                let ready = reference.output.len() / channels;
                let give = if ready >= CHUNK { CHUNK } else if flush { ready } else { 0 };
                let give = give.min(room);
                let expected: Vec<u8> = reference.output.drain(..give * channels)
                    .flat_map(|f| f.to_le_bytes()).collect();
                let left = reference.output.len() / channels;
                let kept = reference.input_frames() as u64;
                let expected_state = (u32::from(give > 0) * OUTPUT_READY)
                    | if left >= CHUNK { MORE_OUTPUT_AVAILABLE } else { NEED_MORE_INPUT };
                let expected_data = (left as u64).min(0xffff)
                    | (used as u64).min(0xffff) << 16 | kept.min(0xffff) << 48;
                let got = run(handle, (&raw const command).cast());
                let (error, got_frames, got_bytes, got_state, got_data, got_pitch) =
                    (got.error, got.frames, got.output_length, got.state, got.state_data, got.pitch);
                assert_eq!((error, got_frames, got_bytes, got_state, got_data, got_pitch.to_bits()),
                    (S_OK, give as u32, expected.len() as u32, expected_state, expected_data, reference.pitch.to_bits()),
                    "channels={channels}, step={step}");
                // SAFETY: exact initialized output span and guards, borrowed only between commands.
                let out = unsafe { std::slice::from_raw_parts(base.add(0x10000), out_bytes + 2) };
                assert_eq!(out[0], 0x5a);
                assert_eq!(&out[1..1 + expected.len()], &expected);
                assert!(out[1 + expected.len()..].iter().all(|&b| b == 0x5a));
            }
            assert_eq!(XApuDisconnect(handle), S_OK);
        }
    }

    /// Stereo PCM at unity pitch, including command enqueue and result dequeue.
    /// `cargo test --release -p larp-hle --lib pcm_output_throughput -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn pcm_output_throughput() {
        const FRAMES: u32 = 960;
        const RUNS: u32 = 8192;
        for options in [0, DEINTERLEAVED_OUTPUT] {
            let (handle, base) = connect(CONVERT_PCM, FRAMES, options);
            let start = activate(0, 2, 1.0);
            assert_eq!({ run(handle, (&raw const start).cast()).error }, S_OK);
            // The connection provides zeroed input and a separate output block.
            let command = Process {
                id: id(PROCESS, 0),
                pitch_ramp: 0.0,
                target_pitch: 1.0,
                first_frame: 0,
                frame_count: FRAMES,
                input_length: FRAMES * 2 * 4,
                input: base,
                output_length: FRAMES * 2 * 4,
                output: base.wrapping_add(0x1_0000),
            };
            let process = || run(handle, (&raw const command).cast()).frames;
            for _ in 0..64 {
                process();
            }
            let before = std::time::Instant::now();
            let frames: u32 = (0..RUNS).map(|_| process()).sum();
            let elapsed = before.elapsed();
            assert_eq!(frames, RUNS * FRAMES);
            let layout = if options == 0 { "interleaved" } else { "planar" };
            println!("{layout} {FRAMES} frames: {:?} per command", elapsed / RUNS);
            assert_eq!(XApuDisconnect(handle), S_OK);
        }
    }

    /// Opus decoded and converted at pitch 2: half the frames, in outputs.
    #[test]
    fn decoded_opus_converts_at_its_pitch() {
        let tone: Vec<f32> = (0..960).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5).collect();
        let mut encoder = OpusEncoder::new(48_000, 1, Application::Audio).unwrap();
        let mut packet = [0u8; 1500];
        let n = encoder.encode(&tone, 960, &mut packet).unwrap();
        let (handle, base) = connect(DECODE_CONVERT_OPUS, 480, 0);
        let start = activate(1, 1, 2.0);
        let error = run(handle, (&raw const start).cast()).error;
        assert_eq!(error, S_OK);
        // SAFETY: inside the connection memory.
        unsafe { std::ptr::copy_nonoverlapping(packet.as_ptr(), base, n) };
        let command = Process {
            id: id(PROCESS, 1),
            pitch_ramp: 0.0,
            target_pitch: 2.0,
            first_frame: 0,
            frame_count: u32::MAX,
            input_length: n as u32,
            input: base,
            output_length: 480 * 4,
            output: base.wrapping_add(0x1_0000),
        };
        // 960 frames at pitch 2: 480 out, one whole output.
        let result = run(handle, (&raw const command).cast());
        let (error, frames, pitch) = (result.error, result.frames, result.pitch);
        assert_eq!((error, frames, pitch), (S_OK, 480, 2.0));
        assert_eq!(XApuDisconnect(handle), S_OK);
    }

    #[test]
    fn decode_convert_opus_drains_and_flushes_empty_input_without_plc() {
        let tone: Vec<f32> = (0..960)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
            .collect();
        let mut encoder = OpusEncoder::new(48_000, 1, Application::Audio).unwrap();
        let mut packet = [0u8; 1500];
        let n = encoder.encode(&tone, 960, &mut packet).unwrap();

        let (handle, base) = connect(DECODE_CONVERT_OPUS, 256, 0);
        let start = activate(1, 1, 1.0);
        let error = run(handle, (&raw const start).cast()).error;
        assert_eq!(error, S_OK);
        // SAFETY: inside the connection memory.
        unsafe { std::ptr::copy_nonoverlapping(packet.as_ptr(), base, n) };
        let mut command = Process {
            id: id(PROCESS, 1),
            pitch_ramp: 0.0,
            target_pitch: 1.0,
            first_frame: 0,
            frame_count: u32::MAX,
            input_length: n as u32,
            input: base,
            output_length: 256 * 4,
            output: base.wrapping_add(0x1_0000),
        };
        // First call decodes 960 frames: emits 256, keeps 703 (1 frame held for interpolation).
        let first = run(handle, (&raw const command).cast());
        let (error, frames, state, kept_after_first) = (
            first.error,
            first.frames,
            first.state,
            (first.state_data & 0xffff) as u32,
        );
        assert_eq!((error, frames), (S_OK, 256));
        assert_ne!(state & MORE_OUTPUT_AVAILABLE, 0);
        assert!(kept_after_first >= 512, "expected multiple buffered chunks, got {kept_after_first}");

        // Drain with null input and `input_length == 0` must succeed without `E_INVALIDARG` or PLC.
        command.input = std::ptr::null();
        command.input_length = 0;
        let drain_null = run(handle, (&raw const command).cast());
        let (error, frames, kept_after_second) = (
            drain_null.error,
            drain_null.frames,
            (drain_null.state_data & 0xffff) as u32,
        );
        assert_eq!((error, frames), (S_OK, 256));
        assert_eq!(kept_after_second, kept_after_first - 256);

        // Drain with non-null input and `input_length == 0` must NOT invoke Opus PLC.
        command.input = base;
        let drain_empty = run(handle, (&raw const command).cast());
        let (error, frames, kept_after_third) = (
            drain_empty.error,
            drain_empty.frames,
            (drain_empty.state_data & 0xffff) as u32,
        );
        assert_eq!((error, frames), (S_OK, 256));
        assert_eq!(kept_after_third, kept_after_second - 256);

        // FLUSH with null empty input drains the exact tail and leaves 0 buffered frames.
        command.id.options = FLUSH;
        command.input = std::ptr::null();
        let flushed = run(handle, (&raw const command).cast());
        let (error, frames, left) = (
            flushed.error,
            flushed.frames,
            (flushed.state_data & 0xffff) as u32,
        );
        assert_eq!((error, frames, left), (S_OK, kept_after_third, 0));

        // Non-zero length with null input is still rejected.
        command.id.options = 0;
        command.input_length = 4;
        let bad = run(handle, (&raw const command).cast());
        assert_eq!({ bad.error }, E_INVALIDARG);

        assert_eq!(XApuDisconnect(handle), S_OK);
    }

    #[test]
    fn decodes_opus_as_the_title_drives_it() {
        assert_eq!(size_of::<ApuResult>(), 0x50);
        // 256 mono/stereo streams, two commands each, as the title connects.
        let input = ConnectInput {
            process: DECODE_OPUS,
            streams: 256,
            commands_per_stream: 2,
            memory: 0x10_4000,
            frames_per_output: 0,
            options: 1,
        };
        let mut output = ConnectOutput {
            memory: std::ptr::null_mut(),
            result_event: std::ptr::null_mut(),
        };
        let mut handle = std::ptr::null_mut();
        assert_eq!(XApuConnect(&input, &mut output, &mut handle), S_OK);
        let base = output.memory.cast::<u8>();

        let activate = Activate {
            id: id(ACTIVATE, 3),
            channels: 2,
            init_length: 0,
            init: std::ptr::null(),
            start_pitch: 1.0,
            processing_length: 0,
            processing: std::ptr::null_mut(),
        };
        assert_eq!(
            XApuEnqueueCommand(handle, (&raw const activate).cast(), std::ptr::null_mut()),
            S_OK
        );

        // A 20 ms stereo packet of a 440 Hz tone.
        let tone: Vec<f32> = (0..960 * 2)
            .map(|i| ((i / 2) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
            .collect();
        let mut encoder = OpusEncoder::new(48_000, 2, Application::Audio).unwrap();
        let mut packet = [0u8; 1500];
        let n = encoder.encode(&tone, 960, &mut packet).unwrap();
        // SAFETY: inside the connection memory.
        unsafe { std::ptr::copy_nonoverlapping(packet.as_ptr(), base, n) };
        let process = Process {
            id: id(PROCESS, 3),
            pitch_ramp: 0.0,
            target_pitch: 1.0,
            first_frame: 0,
            frame_count: 960,
            input_length: n as u32,
            input: base,
            output_length: 0xf00 * 2,
            output: base.wrapping_add(0x14000),
        };
        let mut total = 0;
        assert_eq!(
            XApuEnqueueCommand(handle, (&raw const process).cast(), &mut total),
            S_OK
        );
        assert_eq!(total, 2);
        // Two results queued for stream 3: its queue is full.
        assert_eq!(
            XApuEnqueueCommand(handle, (&raw const process).cast(), &mut total),
            QUEUE_FULL
        );
        assert_eq!(XApuGetResultCount(handle, std::ptr::null_mut()), 2);

        let mut result = std::mem::MaybeUninit::<ApuResult>::zeroed();
        assert_eq!(XApuDequeueResult(handle, result.as_mut_ptr()), S_OK);
        // SAFETY: written above.
        let first = unsafe { result.assume_init() };
        let (kind, error, context) = (first.id.kind, first.error, first.id.context);
        assert_eq!((kind, error, context), (ACTIVATE, S_OK, 0x1234));
        assert_eq!(XApuDequeueResult(handle, result.as_mut_ptr()), S_OK);
        // SAFETY: written above.
        let decoded = unsafe { result.assume_init() };
        let (kind, error, frames, length) = (
            decoded.id.kind,
            decoded.error,
            decoded.frames,
            decoded.output_length,
        );
        assert_eq!((kind, error, frames, length), (PROCESS, S_OK, 960, 960 * 8));
        // SAFETY: the decoder wrote 960 stereo frames there.
        let pcm =
            unsafe { std::slice::from_raw_parts(base.wrapping_add(0x14000).cast::<f32>(), 1920) };
        let energy: f32 = pcm.iter().map(|s| s * s).sum::<f32>() / 1920.0;
        assert!(energy > 0.01, "decoded a tone, energy {energy}");
        assert_eq!(
            XApuDequeueResult(handle, result.as_mut_ptr()),
            PENDING_RESULTS
        );
        let mut dequeued = 0;
        assert_eq!(XApuGetResultCount(handle, &mut dequeued), 0);
        assert_eq!(dequeued, 2);

        // A process on a stream that was never activated fails in its result.
        let mut stray = process;
        stray.id.stream = 4;
        assert_eq!(
            XApuEnqueueCommand(handle, (&raw const stray).cast(), &mut total),
            S_OK
        );
        assert_eq!(XApuDequeueResult(handle, result.as_mut_ptr()), S_OK);
        // SAFETY: written above.
        let error = unsafe { result.assume_init() }.error;
        assert_eq!(error, INVALID_STREAM);
        assert_eq!(XApuDisconnect(handle), S_OK);
    }

    #[test]
    fn decodes_into_unaligned_output_interleaved_and_deinterleaved() {
        let tone: Vec<f32> = (0..960 * 2)
            .map(|i| {
                let phase = (i / 2) as f32 * std::f32::consts::TAU / 48_000.0;
                if i % 2 == 0 {
                    (phase * 440.0).sin() * 0.5
                } else {
                    (phase * 880.0).sin() * 0.25
                }
            })
            .collect();
        let mut encoder = OpusEncoder::new(48_000, 2, Application::Audio).unwrap();
        let mut packet = [0u8; 1500];
        let n = encoder.encode(&tone, 960, &mut packet).unwrap();

        for (options, deinterleaved) in [(0u32, false), (DEINTERLEAVED_OUTPUT, true)] {
            let input = ConnectInput {
                process: DECODE_OPUS,
                streams: 4,
                commands_per_stream: 4,
                memory: 0x4_0000,
                frames_per_output: 0,
                options,
            };
            let mut output = ConnectOutput {
                memory: std::ptr::null_mut(),
                result_event: std::ptr::null_mut(),
            };
            let mut handle = std::ptr::null_mut();
            assert_eq!(XApuConnect(&input, &mut output, &mut handle), S_OK);
            let base = output.memory.cast::<u8>();

            // Invalid channel counts fail cleanly without activating the stream.
            for bad_channels in [0u32, 3, u32::MAX] {
                let bad = Activate {
                    id: id(ACTIVATE, 0),
                    channels: bad_channels,
                    init_length: 0,
                    init: std::ptr::null(),
                    start_pitch: 1.0,
                    processing_length: 0,
                    processing: std::ptr::null_mut(),
                };
                assert_eq!(
                    XApuEnqueueCommand(handle, (&raw const bad).cast(), std::ptr::null_mut()),
                    S_OK
                );
                let mut res = std::mem::MaybeUninit::<ApuResult>::zeroed();
                assert_eq!(XApuDequeueResult(handle, res.as_mut_ptr()), S_OK);
                // SAFETY: written by `XApuDequeueResult`.
                let err = unsafe { res.assume_init() }.error;
                assert_eq!(err, E_INVALIDARG, "channels={bad_channels}");
            }

            // Activate two identical stereo decoders so aligned and unaligned outputs match bit-for-bit.
            for stream in [0u32, 1] {
                let activate = Activate {
                    id: id(ACTIVATE, stream),
                    channels: 2,
                    init_length: 0,
                    init: std::ptr::null(),
                    start_pitch: 1.0,
                    processing_length: 0,
                    processing: std::ptr::null_mut(),
                };
                assert_eq!(
                    XApuEnqueueCommand(handle, (&raw const activate).cast(), std::ptr::null_mut()),
                    S_OK
                );
                let mut res = std::mem::MaybeUninit::<ApuResult>::zeroed();
                assert_eq!(XApuDequeueResult(handle, res.as_mut_ptr()), S_OK);
                // SAFETY: written by `XApuDequeueResult`.
                let err = unsafe { res.assume_init() }.error;
                assert_eq!(err, S_OK);
            }

            // SAFETY: inside the connection memory.
            unsafe { std::ptr::copy_nonoverlapping(packet.as_ptr(), base, n) };
            let aligned_out = base.wrapping_add(0x10000);
            let unaligned_out = base.wrapping_add(0x20001); // 1 mod 4: misaligned for f32

            for (stream, out_ptr, frame_count) in [
                (0u32, aligned_out, 960u32),
                (1u32, unaligned_out, 960u32),
                (1u32, base.wrapping_add(0x30003), 0u32), // zero frames at misaligned ptr
            ] {
                let proc_cmd = Process {
                    id: id(PROCESS, stream),
                    pitch_ramp: 0.0,
                    target_pitch: 1.0,
                    first_frame: 0,
                    frame_count,
                    input_length: n as u32,
                    input: base,
                    output_length: 960 * 8,
                    output: out_ptr,
                };
                assert_eq!(
                    XApuEnqueueCommand(handle, (&raw const proc_cmd).cast(), std::ptr::null_mut()),
                    S_OK
                );
                let mut res = std::mem::MaybeUninit::<ApuResult>::zeroed();
                assert_eq!(XApuDequeueResult(handle, res.as_mut_ptr()), S_OK);
                // SAFETY: written by `XApuDequeueResult`.
                let decoded = unsafe { res.assume_init() };
                let (err, frames, len) = (decoded.error, decoded.frames, decoded.output_length);
                assert_eq!((err, frames, len), (S_OK, frame_count, frame_count * 8));
            }

            // SAFETY: both output regions are inside connection memory and hold 960 * 8 bytes.
            let (aligned_bytes, unaligned_bytes) = unsafe {
                (
                    std::slice::from_raw_parts(aligned_out, 960 * 8),
                    std::slice::from_raw_parts(unaligned_out, 960 * 8),
                )
            };
            assert_eq!(
                unaligned_bytes, aligned_bytes,
                "unaligned output must match aligned output (deinterleaved={deinterleaved})"
            );
            let samples: Vec<f32> = unaligned_bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| f32::from_le_bytes(*c))
                .collect();
            let energy: f32 = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
            assert!(
                energy > 0.01,
                "expected decoded tone (deinterleaved={deinterleaved}), energy={energy}"
            );
            assert_eq!(XApuDisconnect(handle), S_OK);
        }
    }

    #[test]
    fn reactivation_resets_converter_and_keeps_its_allocations() {
        let (handle, _) = connect(CONVERT_PCM, 256, 0);
        let start = activate(0, 2, 0.5);
        assert_eq!({ run(handle, (&raw const start).cast()).error }, S_OK);
        // SAFETY: the connection remains alive until the final disconnect.
        let connection = unsafe { &*handle };
        let (stream_at, input_at, output_at, input_room, output_room) = {
            let state = lock(connection);
            assert!(state.results.capacity() >= 8);
            let mut guard = connection.shared.streams[0].lock().unwrap();
            let stream = guard.as_mut().unwrap();
            let stream_at = stream.allocation_address();
            let Stream::Convert(c) = stream else { panic!("PCM connection must have a PCM stream") };
            c.input.extend([0.25; 32]);
            c.input_head = 8;
            c.output.extend([0.5; 32]);
            c.pos = 0.25;
            c.pitch = 0.25;
            (stream_at, c.input.as_ptr(), c.output.as_slices().0.as_ptr(), c.input.capacity(), c.output.capacity())
        };
        let stop = id(DEACTIVATE, 0);
        assert_eq!({ run(handle, &stop).error }, S_OK);
        assert_eq!(connection.shared.spare[1].lock().unwrap().len(), 1);
        let start = activate(0, 2, 0.75);
        assert_eq!({ run(handle, (&raw const start).cast()).error }, S_OK);
        {
            let guard = connection.shared.streams[0].lock().unwrap();
            let stream = guard.as_ref().unwrap();
            assert_eq!(stream.allocation_address(), stream_at);
            let Stream::Convert(c) = stream else { panic!("PCM connection must have a PCM stream") };
            assert!(c.input.is_empty() && c.output.is_empty());
            assert_eq!(c.input_head, 0, "the #1585 compaction cursor resets too");
            assert_eq!((c.start_pitch, c.pitch, c.pos), (0.75, 0.75, 0.0));
            assert_eq!((c.input.as_ptr(), c.output.as_slices().0.as_ptr()), (input_at, output_at));
            assert_eq!((c.input.capacity(), c.output.capacity()), (input_room, output_room));
        }
        assert_eq!(XApuDisconnect(handle), S_OK);
    }

    #[test]
    fn inactive_streams_are_bounded_and_kept_by_channels() {
        for process in [DECODE_OPUS, DECODE_CONVERT_OPUS, CONVERT_PCM] {
            let (handle, _) = connect(process, if process == DECODE_OPUS { 0 } else { 256 }, 0);
            // SAFETY: a live connection from connect.
            let connection = unsafe { &*handle };
            let rooms = connection.shared.spare.each_ref().map(|b| b.lock().unwrap().capacity());
            let mut first = [[std::ptr::null(); 2]; 2];
            for cycle in 0..8 {
                for channels in 1..=2 {
                    for index in 0..2 {
                        let start = activate(index, channels, 1.0);
                        assert_eq!({ run(handle, (&raw const start).cast()).error }, S_OK);
                        let guard = connection.shared.streams[index as usize].lock().unwrap();
                        let stream = guard.as_ref().unwrap();
                        assert_eq!(stream.channels(), channels as usize);
                        if cycle == 0 { first[channels as usize - 1][index as usize] = stream.allocation_address(); }
                        else { assert!(first[channels as usize - 1].contains(&stream.allocation_address())); }
                    }
                    for index in 0..2 {
                        let stop = id(DEACTIVATE, index);
                        assert_eq!({ run(handle, &stop).error }, S_OK);
                        assert_eq!({ run(handle, &stop).error }, S_OK, "a repeated stop adds no duplicate");
                    }
                    assert_eq!(connection.shared.spare[channels as usize - 1].lock().unwrap().len(), 2);
                    assert_eq!(connection.shared.spare.each_ref().map(|b| b.lock().unwrap().capacity()), rooms);
                }
            }
            let invalid = activate(0, 3, 1.0);
            assert_eq!({ run(handle, (&raw const invalid).cast()).error }, E_INVALIDARG);
            assert_eq!(connection.shared.spare.each_ref().map(|b| b.lock().unwrap().len()), [2, 2]);
            assert_eq!(XApuDisconnect(handle), S_OK);
        }
    }

    #[test]
    fn a_restarted_opus_decoder_matches_a_fresh_stream() {
        for channels in 1..=2 {
            let tone: Vec<f32> = (0..960 * channels)
                .map(|i| ((i / channels) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
                .collect();
            let mut encoder = OpusEncoder::new(48_000, channels, Application::Audio).unwrap();
            let mut packet = [0u8; 1500];
            let n = encoder.encode(&tone, 960, &mut packet).unwrap();
            for process in [DECODE_OPUS, DECODE_CONVERT_OPUS] {
                let mut used = Stream::new(process, channels as u32, 0.5).unwrap();
                let mut actual = vec![0.0; MAX_FRAMES * channels];
                used.parts_mut().0.unwrap().decode(&packet[..n], MAX_FRAMES, &mut actual).unwrap();
                let address = used.allocation_address();
                used.restart(2.0);
                assert_eq!(used.allocation_address(), address);
                let mut fresh = Stream::new(process, channels as u32, 2.0).unwrap();
                let mut expected = vec![0.0; MAX_FRAMES * channels];
                let a = used.parts_mut().0.unwrap().decode(&packet[..n], MAX_FRAMES, &mut actual).unwrap();
                let b = fresh.parts_mut().0.unwrap().decode(&packet[..n], MAX_FRAMES, &mut expected).unwrap();
                assert_eq!(a, b);
                assert!(actual[..a * channels].iter().map(|v| v.to_bits())
                    .eq(expected[..b * channels].iter().map(|v| v.to_bits())));
            }
        }
    }

    /// Actual allocation payloads, excluding allocator rounding and the
    /// unchanged buffers owned by the active decoder/converter.
    #[test]
    fn stream_payload_matches_connection_kind() {
        use std::mem::{size_of, size_of_val};

        // Same fields as the earlier common payload, for the layout comparison.
        #[allow(dead_code)]
        struct CommonPayload {
            decoder: Option<OpusDecoder>,
            converter: Option<Converter>,
        }

        for process in [DECODE_OPUS, DECODE_CONVERT_OPUS, CONVERT_PCM] {
            let (handle, _) = connect(process, if process == DECODE_OPUS { 0 } else { 256 }, 0);
            // SAFETY: this test owns a live connection until disconnect.
            let connection = unsafe { &*handle };
            for channels in 1..=2 {
                let start = activate(0, channels, 1.0);
                assert_eq!({ run(handle, (&raw const start).cast()).error }, S_OK);
                {
                    let guard = connection.shared.streams[0].lock().unwrap();
                    let stream = guard.as_ref().unwrap();
                    let payload = match (process, stream) {
                        (DECODE_OPUS, Stream::Decode(d)) => size_of_val(&**d),
                        (DECODE_CONVERT_OPUS, Stream::DecodeConvert(d)) => size_of_val(&**d),
                        (CONVERT_PCM, Stream::Convert(c)) => size_of_val(&**c),
                        _ => panic!("stream variant must match connection kind"),
                    };
                    if process == CONVERT_PCM {
                        assert!(payload < size_of::<CommonPayload>());
                    }
                    let old_metadata = connection.shared.streams.capacity() * size_of::<Option<Box<CommonPayload>>>()
                        + connection.shared.spare.iter().map(|b| b.lock().unwrap().capacity()).sum::<usize>() * size_of::<Box<CommonPayload>>();
                    let new_metadata = connection.shared.streams.capacity() * size_of::<Mutex<Option<Stream>>>()
                        + connection.shared.spare.iter().map(|b| b.lock().unwrap().capacity()).sum::<usize>() * size_of::<Stream>();
                    println!("process={process} channels={channels}: payload old={} new={payload} B; slot metadata old={old_metadata} new={new_metadata} B; scratch old={} new=0 B",
                        size_of::<CommonPayload>(), MAX_FRAMES * 2 * size_of::<f32>());
                    if process == CONVERT_PCM {
                        assert!(new_metadata + payload < old_metadata + size_of::<CommonPayload>() + MAX_FRAMES * 2 * size_of::<f32>());
                    }
                }
                let stop = id(DEACTIVATE, 0);
                assert_eq!({ run(handle, &stop).error }, S_OK);
            }
            assert_eq!(XApuDisconnect(handle), S_OK);
        }
    }

    /// The decoder-only reset must retain queued PCM and pitch/phase; a
    /// full reset and a reactivation must clear them for both converting kinds.
    #[test]
    fn mode_reset_only_resets_requested_state() {
        for process in [DECODE_CONVERT_OPUS, CONVERT_PCM] {
            let mut stream = Stream::new(process, 2, 0.5).unwrap();
            let at = stream.allocation_address();
            {
                let (_, converter) = stream.parts_mut();
                let c = converter.unwrap();
                c.input.extend([0.25, -0.25, 0.5, -0.5]);
                c.output.extend([0.125, -0.125]);
                c.input_head = 2;
                c.pos = 0.25;
                c.pitch = 2.0;
            }
            stream.reset(true);
            {
                let (_, converter) = stream.parts_mut();
                let c = converter.unwrap();
                assert_eq!(c.input, [0.25, -0.25, 0.5, -0.5]);
                assert!(c.output.iter().copied().eq([0.125, -0.125]));
                assert_eq!((c.input_head, c.pos, c.pitch), (2, 0.25, 2.0));
            }
            stream.reset(false);
            {
                let (_, converter) = stream.parts_mut();
                let c = converter.unwrap();
                assert!(c.input.is_empty() && c.output.is_empty());
                assert_eq!((c.input_head, c.pos, c.pitch), (0, 0.0, 0.5));
            }
            stream.restart(0.75);
            assert_eq!(stream.allocation_address(), at);
            let (_, converter) = stream.parts_mut();
            let c = converter.unwrap();
            assert_eq!((c.start_pitch, c.pitch), (0.75, 0.75));
        }
    }

    /// Drive reset through the public command queue, not merely Stream::reset.
    /// Decoder-only resets must neither discard converted-but-unread PCM nor
    /// alter the converter's pitch/position; both Opus modes must reset history.
    #[test]
    fn reset_command_preserves_mode_lifecycle() {
        #[derive(Debug, PartialEq)]
        struct ConverterState {
            start_pitch: u32,
            pitch: u32,
            phase: u64,
            head: usize,
            input: Vec<u32>,
            output: Vec<u32>,
        }

        fn converter_state(c: &Converter) -> ConverterState {
            ConverterState {
                start_pitch: c.start_pitch.to_bits(),
                pitch: c.pitch.to_bits(),
                phase: c.pos.to_bits(),
                head: c.input_head,
                input: c.input.iter().map(|v| v.to_bits()).collect(),
                output: c.output.iter().map(|v| v.to_bits()).collect(),
            }
        }

        fn assert_fresh_decoder(decoder: &mut OpusDecoder, input: &[u8], channels: usize) {
            let mut reference = OpusDecoder::new(48_000, channels).unwrap();
            let mut actual = vec![0.0; MAX_FRAMES * channels];
            let mut expected = vec![0.0; MAX_FRAMES * channels];
            let got = decoder.decode(input, MAX_FRAMES, &mut actual).unwrap();
            let want = reference.decode(input, MAX_FRAMES, &mut expected).unwrap();
            assert_eq!(got, want);
            let len = got * channels;
            assert!(actual[..len].iter().map(|v| v.to_bits())
                .eq(expected[..len].iter().map(|v| v.to_bits())));
            // Positive control: this packet's consecutive decode is sensitive
            // to history, so a no-op reset cannot pass trivially.
            let repeated = reference.decode(input, MAX_FRAMES, &mut actual).unwrap();
            assert_eq!(repeated, got);
            assert!(actual[..len].iter().zip(&expected[..len])
                .any(|(a, b)| a.to_bits() != b.to_bits()), "fixture must exercise decoder history");
        }

        for process in [DECODE_OPUS, DECODE_CONVERT_OPUS, CONVERT_PCM] {
            for channels in 1..=2 {
                let (handle, base) = connect(process, if process == DECODE_OPUS { 0 } else { 256 }, 0);
                // SAFETY: this test owns a live connection until disconnect.
                let connection = unsafe { &*handle };
                let tone: Vec<f32> = (0..480 * channels as usize)
                    .map(|i| ((i / channels as usize) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
                    .collect();
                let mut packet = [0u8; 1500];
                let pcm: Vec<u8> = tone.iter().flat_map(|v| v.to_le_bytes()).collect();
                let input = if process == CONVERT_PCM {
                    pcm.as_slice()
                } else {
                    let mut encoder = OpusEncoder::new(48_000, channels as usize, Application::Audio).unwrap();
                    let n = encoder.encode(&tone, 480, &mut packet).unwrap();
                    &packet[..n]
                };
                // SAFETY: connect reserves 256 KiB and input is at most 480 stereo f32 samples.
                unsafe { std::ptr::copy_nonoverlapping(input.as_ptr(), base, input.len()) };
                let command = Process {
                    id: id(PROCESS, 0),
                    pitch_ramp: 0.125,
                    target_pitch: 0.75,
                    first_frame: 0,
                    frame_count: 480,
                    input_length: input.len() as u32,
                    input: base,
                    output_length: 480 * channels * 4,
                    output: base.wrapping_add(0x1_0000),
                };
                let mut reset = id(RESET, 0);
                reset.options = RESET_DECODER;
                let start = activate(0, channels, 0.5);
                let stop = id(DEACTIVATE, 0);
                let submit = || run(handle, (&raw const command).cast());
                let activate_stream = || run(handle, (&raw const start).cast());

                assert_eq!({ run(handle, &reset).error }, S_OK, "inactive reset is a no-op");
                assert_eq!({ submit().error }, INVALID_STREAM);
                assert_eq!({ activate_stream().error }, S_OK);
                assert_eq!({ activate_stream().error }, ALREADY_ACTIVE);
                let got = submit();
                assert_eq!({ got.error }, S_OK);
                assert_eq!({ got.frames }, if process == DECODE_OPUS { 480 } else { 256 });

                let (address, before) = {
                    let mut guard = connection.shared.streams[0].lock().unwrap();
                    let stream = guard.as_mut().unwrap();
                    let address = stream.allocation_address();
                    let converted = stream.parts_mut().1.map(|c| converter_state(c));
                    if let Some(c) = &converted {
                        assert!(!c.output.is_empty(), "positive control: unread converted PCM");
                        assert_ne!(c.pitch, c.start_pitch, "positive control: pitch has advanced");
                    } else {
                        assert_eq!(process, DECODE_OPUS);
                    }
                    (address, converted)
                };
                assert_eq!({ run(handle, &reset).error }, S_OK);
                {
                    let mut guard = connection.shared.streams[0].lock().unwrap();
                    let stream = guard.as_mut().unwrap();
                    assert_eq!(stream.allocation_address(), address);
                    let (decoder, converter) = stream.parts_mut();
                    assert_eq!(converter.map(|c| converter_state(c)), before);
                    if let Some(decoder) = decoder {
                        // FFI reset must actually restore fresh history. Reusing the
                        // same packet after the reset must match an independent decoder.
                        assert_fresh_decoder(decoder, input, channels as usize);
                    } else {
                        assert_eq!(process, CONVERT_PCM);
                    }
                }
                reset.options = 0;
                assert_eq!({ run(handle, &reset).error }, S_OK);
                {
                    let mut guard = connection.shared.streams[0].lock().unwrap();
                    let stream = guard.as_mut().unwrap();
                    assert_eq!(stream.allocation_address(), address);
                    let (decoder, converter) = stream.parts_mut();
                    if let Some(c) = converter {
                        assert!(c.input.is_empty() && c.output.is_empty());
                        assert_eq!((c.input_head, c.pos, c.pitch), (0, 0.0, c.start_pitch));
                    }
                    if let Some(decoder) = decoder {
                        assert_fresh_decoder(decoder, input, channels as usize);
                    }
                }
                assert_eq!({ run(handle, &stop).error }, S_OK);
                assert_eq!({ run(handle, &reset).error }, S_OK, "reset after deactivate must not reactivate");
                assert_eq!({ submit().error }, INVALID_STREAM);
                assert_eq!({ activate_stream().error }, S_OK);
                assert_eq!(connection.shared.streams[0].lock().unwrap().as_ref().unwrap().allocation_address(), address);
                assert_eq!({ submit().error }, S_OK);
                assert_eq!(XApuDisconnect(handle), S_OK);
            }
        }
    }

    /// Transplant this test unchanged to the base for A/B measurement.
    /// No time threshold: report distributions for cold connections and
    /// warm per-channel reuse using the same real encoded/PCM inputs.
    #[test]
    #[ignore = "benchmark"]
    fn apu_mode_activation_and_processing_probe() {
        use std::time::Instant;

        fn summary(samples: &mut [u128]) -> [u128; 4] {
            samples.sort_unstable();
            let at = |percent: usize| samples[(samples.len() * percent).div_ceil(100) - 1];
            [at(50), at(95), at(99), at(100)]
        }

        for process in [DECODE_OPUS, DECODE_CONVERT_OPUS, CONVERT_PCM] {
            for channels in 1..=2 {
                let tone: Vec<f32> = (0..960 * channels as usize)
                    .map(|i| ((i / channels as usize) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
                    .collect();
                let mut packet = [0u8; 1500];
                let pcm: Vec<u8> = tone.iter().flat_map(|v| v.to_le_bytes()).collect();
                let bytes = if process == CONVERT_PCM {
                    pcm.as_slice()
                } else {
                    let mut encoder = OpusEncoder::new(48_000, channels as usize, Application::Audio).unwrap();
                    let n = encoder.encode(&tone, 960, &mut packet).unwrap();
                    &packet[..n]
                };
                let chunk = if process == DECODE_OPUS { 0 } else { 960 };
                for cold in [true, false] {
                    let rounds = if cold { 64 } else { 1000 };
                    let mut connect_ns = Vec::with_capacity(rounds);
                    let mut activation_ns = Vec::with_capacity(rounds);
                    let mut processing_ns = Vec::with_capacity(rounds);
                    let mut retire_ns = Vec::with_capacity(rounds);
                    let mut handle = std::ptr::null_mut();
                    let mut base = std::ptr::null_mut();
                    for i in 0..rounds {
                        if cold || i == 0 {
                            let started = Instant::now();
                            (handle, base) = connect(process, chunk, DEINTERLEAVED_OUTPUT);
                            let elapsed = started.elapsed().as_nanos();
                            if cold {
                                connect_ns.push(elapsed);
                            }
                            // SAFETY: connect allocates a 256 KiB title buffer;
                            // bytes holds at most 960 stereo f32 samples.
                            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), base, bytes.len()) };
                        }
                        let start = activate(0, channels, 1.0);
                        let mut command = Process {
                            id: id(PROCESS, 0),
                            pitch_ramp: 0.0,
                            target_pitch: 1.0,
                            first_frame: 0,
                            frame_count: 960,
                            input_length: bytes.len() as u32,
                            input: base,
                            output_length: 960 * channels * 4,
                            output: base.wrapping_add(0x1_0000),
                        };
                        command.id.options = FLUSH;
                        let stop = id(DEACTIVATE, 0);

                        let begun = Instant::now();
                        let result = run(handle, (&raw const start).cast());
                        let activated = begun.elapsed().as_nanos();
                        assert_eq!({ result.error }, S_OK);
                        let begun = Instant::now();
                        let result = run(handle, (&raw const command).cast());
                        let processed = begun.elapsed().as_nanos();
                        let (error, frames) = (result.error, result.frames);
                        assert_eq!(error, S_OK);
                        assert_eq!(frames, if process == DECODE_OPUS { 960 } else { 959 });
                        let begun = Instant::now();
                        let result = run(handle, &stop);
                        let retired = begun.elapsed().as_nanos();
                        assert_eq!({ result.error }, S_OK);
                        if cold || i > 0 {
                            activation_ns.push(activated);
                            processing_ns.push(processed);
                            retire_ns.push(retired);
                        }
                        if cold {
                            assert_eq!(XApuDisconnect(handle), S_OK);
                        }
                    }
                    if !cold {
                        assert_eq!(XApuDisconnect(handle), S_OK);
                    }
                    println!("process={process} channels={channels} cold={cold} n={} activate/process/retire ns [p50,p95,p99,max] {:?} {:?} {:?}",
                        activation_ns.len(), summary(&mut activation_ns), summary(&mut processing_ns), summary(&mut retire_ns));
                    if cold {
                        println!("connect ns [p50,p95,p99,max] {:?}", summary(&mut connect_ns));
                    }
                }
            }
        }
    }

    /// Warm multi-stream batches with both retained channel buckets populated
    /// through real commands. Transplant this benchmark and connect_slots to
    /// the base; compare distributions, not a timing assertion.
    #[test]
    #[ignore = "benchmark"]
    fn apu_mode_retained_multistream_probe() {
        use std::time::Instant;

        fn prepare_inputs(process: u32) -> [Vec<u8>; 2] {
            std::array::from_fn(|i| {
                let channels = i + 1;
                let tone: Vec<f32> = (0..480 * channels)
                    .map(|j| ((j / channels) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
                    .collect();
                if process == CONVERT_PCM {
                    tone.iter().flat_map(|v| v.to_le_bytes()).collect()
                } else {
                    let mut encoder = OpusEncoder::new(48_000, channels, Application::Audio).unwrap();
                    let mut packet = vec![0u8; 1500];
                    let n = encoder.encode(&tone, 480, &mut packet).unwrap();
                    packet.truncate(n);
                    packet
                }
            })
        }

        fn process_stream(
            handle: *mut Connection,
            base: *mut u8,
            lengths: [usize; 2],
            process: u32,
            slot: u32,
            channels: u32,
        ) {
            let at = channels as usize - 1;
            let mut command = Process {
                id: id(PROCESS, slot),
                pitch_ramp: 0.0,
                target_pitch: 1.0,
                first_frame: 0,
                frame_count: 480,
                input_length: lengths[at] as u32,
                input: base.wrapping_add(at * 0x8000),
                output_length: 480 * channels * 4,
                output: base.wrapping_add(0x1_0000),
            };
            command.id.options = FLUSH;
            let result = run(handle, (&raw const command).cast());
            let (error, frames) = (result.error, result.frames);
            assert_eq!(error, S_OK);
            assert_eq!(frames, if process == DECODE_OPUS { 480 } else { 479 });
        }

        for process in [DECODE_OPUS, DECODE_CONVERT_OPUS, CONVERT_PCM] {
            let inputs = prepare_inputs(process);
            let lengths = inputs.each_ref().map(Vec::len);
            for slots in [32, 128, 500] {
                let (handle, base) = connect_slots(process, if process == DECODE_OPUS { 0 } else { 480 }, 0, slots);
                // SAFETY: connect reserves 256 KiB; the two inputs (<=3840 B each)
                // occupy distinct offsets 0 and 0x8000, outside the output at 0x10000.
                for (i, input) in inputs.iter().enumerate() {
                    unsafe { std::ptr::copy_nonoverlapping(input.as_ptr(), base.wrapping_add(i * 0x8000), input.len()) };
                }

                // Fill both channel buckets to their maximum retained count,
                // using real PCM/Opus process commands before deactivation.
                for channels in 1..=2 {
                    for slot in 0..slots {
                        let start = activate(slot, channels, 1.0);
                        assert_eq!({ run(handle, (&raw const start).cast()).error }, S_OK);
                    }
                    for slot in 0..slots {
                        process_stream(handle, base, lengths, process, slot, channels);
                    }
                    for slot in 0..slots {
                        assert_eq!({ run(handle, &id(DEACTIVATE, slot)).error }, S_OK);
                    }
                }
                // SAFETY: test owns this live connection until disconnect.
                let connection = unsafe { &*handle };
                {
                    let spare_lens = connection.shared.spare.each_ref().map(|b| b.lock().unwrap().len());
                    assert_eq!(spare_lens, [slots as usize; 2]);
                    println!("process={process} slots={slots} retained={:?}, stream/spare capacity={}/{:?}",
                        spare_lens,
                        connection.shared.streams.capacity(),
                        connection.shared.spare.each_ref().map(|b| b.lock().unwrap().capacity()));
                }

                for active in [1, slots / 8, slots] {
                    let mut samples = Vec::new();
                    for pass in 0..9 {
                        let channels_for = |slot: u32| 1 + (slot + pass) % 2;
                        let before = Instant::now();
                        for slot in 0..active {
                            let start = activate(slot, channels_for(slot), 1.0);
                            assert_eq!({ run(handle, (&raw const start).cast()).error }, S_OK);
                        }
                        let activation = before.elapsed().as_nanos();
                        let before = Instant::now();
                        for slot in 0..active {
                            process_stream(handle, base, lengths, process, slot, channels_for(slot));
                        }
                        let processing = before.elapsed().as_nanos();
                        let before = Instant::now();
                        for slot in 0..active {
                            assert_eq!({ run(handle, &id(DEACTIVATE, slot)).error }, S_OK);
                        }
                        let retirement = before.elapsed().as_nanos();
                        if pass != 0 {
                            samples.push([activation, processing, retirement]);
                        }
                        assert!(connection.shared.streams.iter().all(|s| s.lock().unwrap().is_none()));
                        assert_eq!(connection.shared.spare.each_ref().map(|b| b.lock().unwrap().len()), [slots as usize; 2]);
                    }
                    // Report every sample (batch nanoseconds). Paired base/head
                    // fresh-process runs can compare median and spread directly.
                    println!("process={process} slots={slots} active={active} batches ns [activate, process, retire]={samples:?}");
                }
                assert_eq!(XApuDisconnect(handle), S_OK);
            }
        }
    }

    #[test]
    fn converter_compacts_input_lazily_and_reuses_capacity() {
        let mut conv = Converter::new(2, 1.0);
        for f in 0..8 {
            conv.input.push(f as f32);
            conv.input.push(-(f as f32));
        }
        let cap_before = conv.input.capacity();
        // Advance halfway: input_head < len / 2 until consumed >= len / 2.
        let used = conv.run(1.0, 0.0);
        assert_eq!(used, 7);
        assert_eq!(conv.input_head, 0, ">= half consumed should trigger compaction");
        assert_eq!(conv.input_frames(), 1);
        assert_eq!(&conv.input, &[7.0, -7.0]);
        assert_eq!(conv.input.capacity(), cap_before);

        // Append lots so remaining keeps input_head < half, then check output consistency.
        for f in 8..20 {
            conv.input.push(f as f32);
            conv.input.push(-(f as f32));
        }
        conv.input_head = 0;
        // Consume only 2 of 13 frames by temporarily checking compact_input threshold directly.
        conv.input_head = 4; // 4 < 26 / 2
        conv.compact_input();
        assert_eq!(conv.input_head, 4, "prefix under half stays unshifted");
        assert_eq!(conv.input_frames(), 11);

        conv.reset();
        assert_eq!(conv.input_head, 0);
        assert_eq!(conv.input_frames(), 0);
        assert!(conv.output.is_empty());
    }

    #[test]
    fn decode_into_scratch_reuses_buffer_without_shrinking() {
        let tone: Vec<f32> = (0..960)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
            .collect();
        let mut encoder = OpusEncoder::new(48_000, 1, Application::Audio).unwrap();
        let mut packet = [0u8; 1500];
        let n = encoder.encode(&tone, 960, &mut packet).unwrap();

        let mut decoder = OpusDecoder::new(48_000, 1).unwrap();
        let mut scratch = Vec::new();
        let first_len = decode_into_scratch(&mut decoder, &packet[..n], &mut scratch, 0, 960)
            .expect("first decode")
            .len();
        assert_eq!(first_len, 960);
        let cap = scratch.capacity();
        let ptr = scratch.as_ptr();
        assert!(cap >= MAX_FRAMES);

        let second = decode_into_scratch(&mut decoder, &packet[..n], &mut scratch, 10, 100)
            .expect("second decode");
        assert_eq!(second.len(), 100);
        assert_eq!(scratch.capacity(), cap);
        assert_eq!(scratch.as_ptr(), ptr, "scratch buffer should be reused in place");
    }
}

/// Sizes and offsets as the console lays them out.
#[cfg(test)]
mod abi {
    use super::*;

    #[test]
    fn layouts_match_the_console() {
        assert_layout!(ConnectInput, 24, {
            process: 0, streams: 4, commands_per_stream: 8, memory: 12, frames_per_output: 16, options: 20,
        });
        assert_layout!(ConnectOutput, 16, { memory: 0, result_event: 8 });
        assert_layout!(CommandId, 24, { kind: 0, stream: 4, sequence: 8, options: 12, context: 16 });
        assert_layout!(Activate, 56, {
            id: 0, channels: 24, init_length: 28, init: 32, start_pitch: 40, processing_length: 44,
            processing: 48,
        });
        assert_layout!(Process, 64, {
            id: 0, pitch_ramp: 24, target_pitch: 28, first_frame: 32, frame_count: 36,
            input_length: 40, input: 44, output_length: 52, output: 56,
        });
        assert_layout!(ApuResult, 80, {
            id: 0, state: 24, state_data: 28, usec: 36, error: 44, frames: 48, output_length: 52,
            output: 56, pitch: 64, input_length: 68, input: 72,
        });
    }
}

#[cfg(test)]
#[path = "apu_lock_bench.rs"]
mod lock_bench;

#[cfg(test)]
#[path = "apu_resampler_bench.rs"]
mod resampler_bench;

#[cfg(test)]
#[test]
fn out_of_order_worker_completion_only_publishes_the_ready_prefix() {
    let input = ConnectInput {
        process: DECODE_OPUS,
        streams: 2,
        commands_per_stream: 1,
        memory: 16,
        frames_per_output: 0,
        options: 0,
    };
    let mut output = std::mem::MaybeUninit::uninit();
    let mut handle = std::ptr::null_mut();
    assert_eq!(XApuConnect(&input, output.as_mut_ptr(), &mut handle), S_OK);
    // SAFETY: the connection stays live until both workers finish.
    let connection = unsafe { &*handle };
    let mut jobs = Vec::new();
    for stream in 0..2 {
        let id = CommandId { kind: NOTIFY, stream, sequence: 1, options: SIGNAL, context: 0 };
        assert_eq!(enqueue(connection, id, || Some(Command::Notify), |_, job| jobs.push(job)), S_OK);
    }
    let second = jobs.pop().unwrap();
    std::thread::spawn(move || run_job(second)).join().unwrap();
    let mut out = std::mem::MaybeUninit::uninit();
    assert_eq!(XApuGetResultCount(handle, std::ptr::null_mut()), 0);
    assert_eq!(XApuDequeueResult(handle, out.as_mut_ptr()), PENDING_RESULTS);
    let first = jobs.pop().unwrap();
    let worker = std::thread::spawn(move || run_job(first));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while XApuGetResultCount(handle, std::ptr::null_mut()) != 2 {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    for expected in 0..2 {
        assert_eq!(XApuDequeueResult(handle, out.as_mut_ptr()), S_OK);
        // SAFETY: the successful dequeue initialized this result.
        let stream = unsafe { out.assume_init() }.id.stream;
        assert_eq!(stream, expected);
    }
    assert_eq!(connection.shared.owed.load(Ordering::Acquire), 0);
    assert_eq!(XApuDisconnect(handle), S_OK);
    worker.join().unwrap();
}

#[cfg(test)]
#[test]
fn result_reservation_stays_exclusive_through_dispatch() {
    let input = ConnectInput {
        process: DECODE_OPUS,
        streams: 1,
        commands_per_stream: 2,
        memory: 16,
        frames_per_output: 0,
        options: 0,
    };
    let mut output = std::mem::MaybeUninit::uninit();
    let mut handle = std::ptr::null_mut();
    assert_eq!(XApuConnect(&input, output.as_mut_ptr(), &mut handle), S_OK);
    // SAFETY: the connection stays live through the last dequeue.
    let connection = unsafe { &*handle };
    let mut jobs = VecDeque::new();
    for sequence in 1..=3 {
        let id = CommandId {
            kind: NOTIFY,
            stream: 0,
            sequence,
            options: 0,
            context: 0,
        };
        let status = enqueue(connection, id, || Some(Command::Notify), |total, job| {
            // A second submitter cannot reserve its slot and overtake us,
            // even if we are descheduled immediately before the FIFO send.
            assert!(matches!(
                connection.state.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            assert_eq!(total, sequence);
            jobs.push_back(job);
        });
        assert_eq!(status, if sequence <= 2 { S_OK } else { QUEUE_FULL });
    }
    assert_eq!(jobs.len(), 2);
    assert_eq!(XApuGetResultCount(handle, std::ptr::null_mut()), 0);
    for (index, job) in jobs.into_iter().enumerate() {
        run_job(job);
        let mut out = std::mem::MaybeUninit::uninit();
        assert_eq!(XApuDequeueResult(handle, out.as_mut_ptr()), S_OK);
        // SAFETY: a successful dequeue initializes the complete result.
        let sequence = unsafe { out.assume_init() }.id.sequence;
        assert_eq!(sequence, index as u32 + 1);
    }
    assert_eq!(connection.shared.in_flight.load(Ordering::Acquire), 0);
    assert_eq!(XApuDisconnect(handle), S_OK);
}

#[cfg(test)]
#[test]
fn actual_async_workers_rewake_ready_gap_and_disconnect_drains() {
    use std::io::Read;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    const CHILD: &str = "LARP_TEST_APU_READY_GAP_CHILD";
    if std::env::var_os(CHILD).as_deref() == Some(std::ffi::OsStr::new("1")) {
        ready_gap_child();
        return;
    }
    // A panic after handing work to a broken implementation may leave
    // raw handles/threads that cannot safely be reclaimed. Isolate that
    // failure, let the OS reclaim the child, and bound a stuck drain.
    let (_, module) = module_path!().split_once("::").expect("test module");
    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            // Covers a panic while creating readers or polling the child.
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = ChildGuard(Command::new(std::env::current_exe().expect("test executable"))
        .env(CHILD, "1")
        .env("LARP_AUDIO_ASYNC", "0")
        .arg("--exact")
        .arg(format!("{module}::actual_async_workers_rewake_ready_gap_and_disconnect_drains"))
        .arg("--nocapture")
        .arg("--test-threads=1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn().expect("spawn isolated APU fixture"));
    // Drain both pipes concurrently: a slow reader must not stall workers.
    let mut stdout = child.0.stdout.take().unwrap();
    let mut stderr = child.0.stderr.take().unwrap();
    let output = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let errors = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.0.try_wait().expect("poll isolated APU fixture") {
            break Some(status);
        }
        if start.elapsed() >= Duration::from_secs(30) {
            let _ = child.0.kill();
            let _ = child.0.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = output.join().unwrap();
    let stderr = errors.join().unwrap();
    let stdout = String::from_utf8_lossy(&stdout);
    let stderr = String::from_utf8_lossy(&stderr);
    assert!(
        status.is_some_and(|s| s.success())
            && stdout.lines().any(|line| line.starts_with("test result: ok. 1 passed;")),
        "isolated APU fixture did not finish one successful test (timeout or failure):\n{stdout}{stderr}"
    );
}

#[cfg(test)]
fn ready_gap_child() {
    use std::sync::mpsc::{self, TryRecvError};
    use std::time::Duration;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    const TIMEOUT: Duration = Duration::from_secs(5);

    let input = ConnectInput {
        process: DECODE_OPUS, streams: 2, commands_per_stream: 2,
        memory: 16, frames_per_output: 0, options: RESULT_EVENT,
    };
    let mut output = std::mem::MaybeUninit::uninit();
    let mut handle = std::ptr::null_mut();
    assert_eq!(XApuConnect(&input, output.as_mut_ptr(), &mut handle), S_OK);
    // SAFETY: successful connect initialized output; this fixture exclusively
    // configures its fresh handle before any submit or disconnect.
    let event = unsafe { output.assume_init() }.result_event;
    let (release, gated) = mpsc::channel::<()>();
    let gated = Arc::new(Mutex::new(gated));
    let (started_tx, started_rx) = mpsc::channel();
    let (closing_tx, closing_rx) = mpsc::sync_channel(2);
    let (done_tx, done_rx) = mpsc::channel();
    let gate_failed = Arc::new(AtomicBool::new(false));
    let pool = Workers::test_plain(2, |worker| {
        let gated = Arc::clone(&gated);
        let gate_failed = Arc::clone(&gate_failed);
        let started = started_tx.clone();
        move |job: Job| {
            let stream = job.stream;
            let _ = started.send((worker, stream));
            if stream == 0 {
                // A failed assertion must not permanently strand a worker.
                if gated.lock().unwrap_or_else(|e| e.into_inner()).recv_timeout(TIMEOUT).is_err() {
                    gate_failed.store(true, Ordering::Release);
                }
            }
            run_job(job);
        }
    });
    let shared = unsafe {
        let connection = &mut *handle;
        connection.asynchronous = true;
        connection.test_workers = Some(pool);
        connection.disconnect_entered = Some(closing_tx);
        Arc::clone(&connection.shared)
    };
    let notify = |stream, sequence, options| {
        let id = CommandId { kind: NOTIFY, stream, sequence, options, context: 0 };
        assert_eq!(XApuEnqueueCommand(handle, &id, std::ptr::null_mut()), S_OK);
    };
    // First command is deliberately held on worker zero. The second runs
    // on worker one and signals the actual auto-reset Win32 event.
    notify(0, 1, 0);
    assert_eq!(started_rx.recv_timeout(TIMEOUT).unwrap(), (0, 0));
    notify(1, 2, SIGNAL);
    assert_eq!(started_rx.recv_timeout(TIMEOUT).unwrap(), (1, 1));
    assert_eq!(unsafe { WaitForSingleObject(event, 5000) }, 0, "signal behind gap");
    assert_eq!(shared.owed.load(Ordering::Acquire), 1);
    let mut result = std::mem::MaybeUninit::uninit();
    assert_eq!(XApuGetResultCount(handle, std::ptr::null_mut()), 0);
    assert_eq!(XApuDequeueResult(handle, result.as_mut_ptr()), PENDING_RESULTS);

    // Completing the unsignaled prefix must restore the consumed event;
    // without the owed wake relay the title may never poll these results.
    release.send(()).unwrap();
    assert_eq!(unsafe { WaitForSingleObject(event, 5000) }, 0, "ready-prefix relay");
    assert_eq!(XApuGetResultCount(handle, std::ptr::null_mut()), 2);
    for sequence in 1..=2 {
        assert_eq!(XApuDequeueResult(handle, result.as_mut_ptr()), S_OK);
        let actual = unsafe { result.assume_init() };
        // ApuResult is packed; assertion macros borrow their operands.
        // Copy both fields to aligned locals instead of borrowing them.
        let error = actual.error;
        let actual_sequence = actual.id.sequence;
        assert_eq!(error, S_OK, "worker command must succeed");
        assert_eq!(actual_sequence, sequence);
    }
    assert_eq!(shared.owed.load(Ordering::Acquire), 0);

    // Reverse completion order. The first result alone owes no wake.
    notify(1, 3, 0);
    assert_eq!(started_rx.recv_timeout(TIMEOUT).unwrap(), (1, 1));
    let since = std::time::Instant::now();
    while shared.in_flight.load(Ordering::Acquire) != 0 {
        assert!(since.elapsed() < TIMEOUT, "the plain result did not finish");
        std::thread::yield_now();
    }
    assert_eq!(XApuGetResultCount(handle, std::ptr::null_mut()), 1);
    // SAFETY: this connection keeps its event open until disconnect.
    assert_eq!(unsafe { WaitForSingleObject(event, 0) }, windows_sys::Win32::Foundation::WAIT_TIMEOUT, "no signal yet");
    notify(0, 4, SIGNAL);
    assert_eq!(started_rx.recv_timeout(TIMEOUT).unwrap(), (0, 0));
    release.send(()).unwrap();
    // SAFETY: the event is still owned by the live connection.
    assert_eq!(unsafe { WaitForSingleObject(event, 5000) }, 0);
    assert_eq!(XApuGetResultCount(handle, std::ptr::null_mut()), 2);
    for _ in 0..2 {
        assert_eq!(XApuDequeueResult(handle, result.as_mut_ptr()), S_OK);
    }
    assert_eq!(shared.owed.load(Ordering::Acquire), 0);

    // Disconnect must wait for this accepted job before closing the event.
    notify(0, 5, 0);
    assert_eq!(started_rx.recv_timeout(TIMEOUT).unwrap(), (0, 0));
    let raw = handle as usize;
    let closer = std::thread::spawn(move || {
        let hr = XApuDisconnect(raw as *mut Connection);
        let _ = done_tx.send(hr);
    });
    // Two notifications from separate iterations inside the actual
    // nonzero wait loop, not merely a pre-wait entry signal.
    closing_rx.recv_timeout(TIMEOUT).unwrap();
    closing_rx.recv_timeout(TIMEOUT).unwrap();
    assert!(!gate_failed.load(Ordering::Acquire), "worker gate timed out");
    assert!(shared.in_flight.load(Ordering::Acquire) >= 1);
    assert_eq!(done_rx.try_recv(), Err(TryRecvError::Empty));
    release.send(()).unwrap();
    drop(release);
    assert_eq!(done_rx.recv_timeout(TIMEOUT).unwrap(), S_OK);
    closer.join().unwrap();
    assert_eq!(shared.in_flight.load(Ordering::Acquire), 0);
    assert!(!gate_failed.load(Ordering::Acquire), "worker gate timed out");
}
