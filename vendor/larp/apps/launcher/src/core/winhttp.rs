// SPDX-License-Identifier: GPL-3.0-or-later
//! Large downloads through Windows' own HTTP client, with the proxy the PC is set to.

use super::net::{
    MAX_REDIRECTS, Net, ResponseHead, ResponseSink, host_of, interrupted, parse_decimal,
    redirect_url, refusal,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    fmt,
    mem::{offset_of, size_of},
    ptr::{null, null_mut},
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{GetLastError, HMODULE},
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
    w,
};

const STREAM_CHUNK_BYTES: usize = 1 << 16;

type HInternet = *mut c_void;
type StatusCallback = unsafe extern "system" fn(HInternet, usize, u32, *mut c_void, u32);

const ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const FLAG_ASYNC: u32 = 0x1000_0000;
const FLAG_SECURE: u32 = 0x0080_0000;
const OPTION_CONTEXT_VALUE: u32 = 45;
const QUERY_CONTENT_LENGTH: u32 = 5;
const QUERY_STATUS_CODE: u32 = 19;
const QUERY_CONTENT_RANGE: u32 = 53;
const QUERY_LOCATION: u32 = 33;
const OPTION_DISABLE_FEATURE: u32 = 63;
const DISABLE_REDIRECTS: u32 = 0x0000_0002;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const STATUS_HANDLE_CLOSING: u32 = 0x0000_0800;
const STATUS_HEADERS_AVAILABLE: u32 = 0x0002_0000;
const STATUS_DATA_AVAILABLE: u32 = 0x0004_0000;
const STATUS_READ_COMPLETE: u32 = 0x0008_0000;
const STATUS_REQUEST_ERROR: u32 = 0x0020_0000;
const STATUS_SEND_COMPLETE: u32 = 0x0040_0000;
const WATCHED_STATUSES: u32 = STATUS_HANDLE_CLOSING
    | STATUS_HEADERS_AVAILABLE
    | STATUS_DATA_AVAILABLE
    | STATUS_READ_COMPLETE
    | STATUS_REQUEST_ERROR
    | STATUS_SEND_COMPLETE;
const INVALID_CALLBACK: usize = usize::MAX;
const CANCEL_POLL: Duration = Duration::from_millis(50);
const CLOSE_WAIT: Duration = Duration::from_secs(1);

#[repr(C)]
struct UrlComponents {
    size: u32,
    scheme: *mut u16,
    scheme_length: u32,
    scheme_id: i32,
    host: *mut u16,
    host_length: u32,
    port: u16,
    user: *mut u16,
    user_length: u32,
    password: *mut u16,
    password_length: u32,
    path: *mut u16,
    path_length: u32,
    extra: *mut u16,
    extra_length: u32,
}

#[repr(C)]
struct AsyncResult {
    call: usize,
    error: u32,
}

// These layouts are passed directly to WinHTTP and read back from its callbacks.
// LARP's Windows launcher is x64; fail the build if the ABI layout changes.
const _: () = {
    assert!(size_of::<UrlComponents>() == 104);
    assert!(offset_of!(UrlComponents, scheme) == 8);
    assert!(offset_of!(UrlComponents, scheme_length) == 16);
    assert!(offset_of!(UrlComponents, host) == 24);
    assert!(offset_of!(UrlComponents, port) == 36);
    assert!(offset_of!(UrlComponents, path) == 72);
    assert!(offset_of!(UrlComponents, extra) == 88);
    assert!(size_of::<AsyncResult>() == 16);
    assert!(offset_of!(AsyncResult, error) == 8);
};

macro_rules! winhttp_api {
    ($($field:ident = $symbol:literal: fn($($arg:ty),*) -> $ret:ty;)*) => {
        struct Api {
            $($field: unsafe extern "system" fn($($arg),*) -> $ret,)*
        }

        impl Api {
            /// # Safety
            /// The module must be a loaded WinHTTP DLL that remains loaded for this process.
            unsafe fn load(module: HMODULE) -> Result<Self> {
                Ok(Self {
                    // SAFETY: Each export is resolved by its documented WinHTTP symbol
                    // in the system32 DLL, and its ABI signature is declared above.
                    $($field: unsafe {
                        std::mem::transmute::<
                            unsafe extern "system" fn() -> isize,
                            unsafe extern "system" fn($($arg),*) -> $ret,
                        >(
                            GetProcAddress(module, concat!($symbol, "\0").as_ptr())
                                .context(concat!("Missing WinHTTP symbol ", $symbol))?,
                        )
                    },)*
                })
            }
        }
    };
}

winhttp_api! {
    open = "WinHttpOpen": fn(*const u16, u32, *const u16, *const u16, u32) -> HInternet;
    set_timeouts = "WinHttpSetTimeouts": fn(HInternet, i32, i32, i32, i32) -> i32;
    set_option = "WinHttpSetOption": fn(HInternet, u32, *const c_void, u32) -> i32;
    set_callback = "WinHttpSetStatusCallback": fn(HInternet, StatusCallback, u32, usize) -> usize;
    connect = "WinHttpConnect": fn(HInternet, *const u16, u16, u32) -> HInternet;
    open_request = "WinHttpOpenRequest": fn(
        HInternet, *const u16, *const u16, *const u16, *const u16, *const *const u16, u32
    ) -> HInternet;
    send = "WinHttpSendRequest": fn(
        HInternet, *const u16, u32, *const c_void, u32, u32, usize
    ) -> i32;
    receive = "WinHttpReceiveResponse": fn(HInternet, *mut c_void) -> i32;
    query_headers = "WinHttpQueryHeaders": fn(
        HInternet, u32, *const u16, *mut c_void, *mut u32, *mut u32
    ) -> i32;
    query_data = "WinHttpQueryDataAvailable": fn(HInternet, *mut u32) -> i32;
    read_data = "WinHttpReadData": fn(HInternet, *mut c_void, u32, *mut u32) -> i32;
    close = "WinHttpCloseHandle": fn(HInternet) -> i32;
    crack_url = "WinHttpCrackUrl": fn(*const u16, u32, u32, *mut UrlComponents) -> i32;
}

fn api() -> Result<&'static Api> {
    static API: OnceLock<std::result::Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: LoadLibraryExW is restricted to system32. The module handle is
        // intentionally retained for process lifetime, keeping all resolved exports valid.
        let load = || unsafe {
            let module = LoadLibraryExW(w!("winhttp.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            ensure!(!module.is_null(), "Failed to load winhttp.dll");
            Api::load(module)
        };
        load().map_err(|error| format!("{error:#}"))
    })
    .as_ref()
    .map_err(|error| CallFailed(error.clone()).into())
}

/// WinHTTP itself failed: no server has answered, and nothing was refused by this launcher.
#[derive(Debug)]
pub(super) struct CallFailed(String);

impl fmt::Display for CallFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CallFailed {}

fn failed(step: &str, error: u32) -> anyhow::Error {
    CallFailed(format!("{step} failed (error {error})")).into()
}

fn succeeded(result: i32, step: &str) -> Result<()> {
    // SAFETY: GetLastError is thread-local and is read immediately after the WinHTTP call.
    let error = unsafe { GetLastError() };
    if result == 0 { Err(failed(step, error)) } else { Ok(()) }
}

struct Target {
    host: Vec<u16>,
    path: Vec<u16>,
    port: u16,
    secure: bool,
    name: String,
}

impl Target {
    fn parse(url: &str) -> Result<Self> {
        let api = api()?;
        let secure = url.starts_with("https://");
        let url: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
        let (mut host, mut path, mut extra) = (vec![0; 512], vec![0; 4096], vec![0; 4096]);
        let mut parts = UrlComponents {
            size: size_of::<UrlComponents>() as u32,
            scheme: null_mut(),
            scheme_length: 0,
            scheme_id: 0,
            host: host.as_mut_ptr(),
            host_length: host.len() as u32,
            port: 0,
            user: null_mut(),
            user_length: 0,
            password: null_mut(),
            password_length: 0,
            path: path.as_mut_ptr(),
            path_length: path.len() as u32,
            extra: extra.as_mut_ptr(),
            extra_length: extra.len() as u32,
        };
        succeeded(
            // SAFETY: URL is NUL-terminated; all output pointers and capacities in parts
            // refer to live Vec allocations for the duration of this synchronous call.
            unsafe { (api.crack_url)(url.as_ptr(), 0, 0, &mut parts) },
            "WinHttpCrackUrl",
        )?;
        host.truncate(parts.host_length as usize);
        path.truncate(parts.path_length as usize);
        path.extend_from_slice(&extra[..parts.extra_length as usize]);
        if path.is_empty() {
            path.push(b'/'.into());
        }
        let name = String::from_utf16_lossy(&host);
        host.push(0);
        path.push(0);
        let port = match parts.port {
            0 if secure => 443,
            0 => 80,
            port => port,
        };
        Ok(Self {
            host,
            path,
            port,
            secure,
            name,
        })
    }
}

struct Timeouts {
    resolve_ms: i32,
    connect_ms: i32,
    send_ms: i32,
    receive_ms: i32,
}

const TIMEOUTS: Timeouts = Timeouts {
    resolve_ms: 20_000,
    connect_ms: 20_000,
    send_ms: 60_000,
    receive_ms: 60_000,
};

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Sent,
    Headers,
    Available(u32),
    Read(u32),
    Failed(u32),
    Closed,
}

/// Where the events of each open request go. WinHTTP is given a number for it and no
/// pointer: a callback that has not returned yet when its event is read, or one that comes
/// after the last, then finds nothing that can have been freed.
static LISTENERS: Mutex<BTreeMap<usize, Sender<Event>>> = Mutex::new(BTreeMap::new());

fn listen(events: Sender<Event>) -> usize {
    // 0 is WinHTTP's own word for no context.
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let context = NEXT.fetch_add(1, Ordering::Relaxed);
    listeners().insert(context, events);
    context
}

fn listeners() -> std::sync::MutexGuard<'static, BTreeMap<usize, Sender<Event>>> {
    LISTENERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Hands `event` to the request of `context`. The sender in use is this call's own, so what
/// it needs stays until it is done, also when the request reads the event and is gone
/// before that. `sent` is for the test of just that.
fn deliver(context: usize, event: Event, sent: impl FnOnce(&Sender<Event>)) {
    let events = if event == Event::Closed {
        // The last one of a request.
        listeners().remove(&context)
    } else {
        listeners().get(&context).cloned()
    };
    if let Some(events) = events {
        let _ = events.send(event);
        sent(&events);
    }
}

unsafe extern "system" fn on_status(
    _handle: HInternet,
    context: usize,
    status: u32,
    info: *mut c_void,
    info_length: u32,
) {
    let event = match status {
        STATUS_SEND_COMPLETE => Event::Sent,
        STATUS_HEADERS_AVAILABLE => Event::Headers,
        STATUS_DATA_AVAILABLE if !info.is_null() && info_length >= size_of::<u32>() as u32 => {
            // SAFETY: WinHTTP supplies a DWORD for DATA_AVAILABLE and info_length is checked.
            Event::Available(unsafe { info.cast::<u32>().read_unaligned() })
        }
        STATUS_DATA_AVAILABLE => return,
        STATUS_READ_COMPLETE => Event::Read(info_length),
        STATUS_REQUEST_ERROR
            if !info.is_null() && info_length >= size_of::<AsyncResult>() as u32 =>
        {
            // SAFETY: WinHTTP supplies WINHTTP_ASYNC_RESULT here; the callback checked its size.
            Event::Failed(unsafe { info.cast::<AsyncResult>().read_unaligned() }.error)
        }
        STATUS_REQUEST_ERROR => return,
        STATUS_HANDLE_CLOSING => Event::Closed,
        _ => return,
    };
    deliver(context, event, |_| {});
}

struct Handle(HInternet, &'static Api);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: This Handle uniquely owns the WinHTTP handle and closes it once.
        unsafe { (self.1.close)(self.0) };
    }
}

struct Shared {
    context: usize,
    chunk: *mut [u8],
    headers: *mut [u16],
}

// SAFETY: Shared owns the read buffer and the header buffer; Request waits for
// HANDLE_CLOSING before freeing them. The read buffer is consumed only after
// READ_COMPLETE, and headers remain immutable.
unsafe impl Send for Shared {}

impl Shared {
    fn new(events: Sender<Event>, headers: Vec<u16>) -> Self {
        Self {
            context: listen(events),
            chunk: Box::into_raw(vec![0; STREAM_CHUNK_BYTES].into_boxed_slice()),
            headers: Box::into_raw(headers.into_boxed_slice()),
        }
    }

    /// # Safety
    /// WinHTTP must have delivered HANDLE_CLOSING, or the callback must never have been registered.
    unsafe fn free(self) {
        listeners().remove(&self.context);
        // SAFETY: The caller guarantees WinHTTP no longer has access to any of these allocations.
        unsafe {
            // SAFETY: The chunk buffer is uniquely owned by Shared and no read is pending after close.
            drop(Box::from_raw(self.chunk));
            // SAFETY: The header buffer is uniquely owned by Shared and remains live until close.
            drop(Box::from_raw(self.headers));
        }
    }
}

struct Closing {
    shared: Shared,
    received: Receiver<Event>,
}

impl Closing {
    fn finish(self, limit: Duration) -> Option<Self> {
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.received.recv_timeout(left) {
                // Nobody left who could send: the event was read before.
                Ok(Event::Closed) | Err(RecvTimeoutError::Disconnected) => {
                    // SAFETY: HANDLE_CLOSING is the final callback; WinHTTP no longer uses Shared's buffers.
                    unsafe { self.shared.free() };
                    return None;
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return Some(self),
            }
        }
    }

    fn finish_in_background(self) {
        let mut closing = Some(self);
        let _ = std::thread::Builder::new().spawn(move || {
            while let Some(waiting) = closing.take() {
                closing = waiting.finish(Duration::from_secs(60));
            }
        });
    }
}

struct Request {
    handle: HInternet,
    api: &'static Api,
    closing: Option<Closing>,
}

impl Request {
    fn open(connection: &Handle, target: &Target, headers: &[(&str, &str)]) -> Result<Self> {
        let api = connection.1;
        let verb: Vec<u16> = "GET\0".encode_utf16().collect();
        // SAFETY: The connection is live, and verb/target.path are NUL-terminated
        // buffers that remain valid for the duration of this synchronous call.
        let handle = unsafe {
            (api.open_request)(
                connection.0,
                verb.as_ptr(),
                target.path.as_ptr(),
                null(),
                null(),
                null(),
                if target.secure { FLAG_SECURE } else { 0 },
            )
        };
        succeeded(i32::from(!handle.is_null()), "WinHttpOpenRequest")?;
        let unwatched = Handle(handle, api);
        let disable_redirects = DISABLE_REDIRECTS;
        succeeded(
            // SAFETY: The request handle is live and WinHTTP copies the plain DWORD option value.
            unsafe {
                (api.set_option)(
                    handle,
                    OPTION_DISABLE_FEATURE,
                    (&raw const disable_redirects).cast(),
                    size_of::<u32>() as u32,
                )
            },
            "WinHttpSetOption(WINHTTP_DISABLE_REDIRECTS)",
        )?;
        let headers: String = headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect();
        let (events, received) = channel();
        let shared = Shared::new(events, headers.encode_utf16().collect());
        let context = shared.context;
        // SAFETY: The handle is live; context is a plain number, and WinHTTP copies the
        // option value synchronously.
        let watched = unsafe {
            succeeded(
                (api.set_option)(
                    handle,
                    OPTION_CONTEXT_VALUE,
                    (&raw const context).cast(),
                    size_of::<usize>() as u32,
                ),
                "WinHttpSetOption",
            )
            .and_then(|()| {
                let previous = (api.set_callback)(handle, on_status, WATCHED_STATUSES, 0);
                succeeded(
                    i32::from(previous != INVALID_CALLBACK),
                    "WinHttpSetStatusCallback",
                )
            })
        };
        if let Err(error) = watched {
            drop(unwatched);
            // SAFETY: Callback registration failed and nothing was sent, so WinHTTP has none of the buffers.
            unsafe { shared.free() };
            return Err(error);
        }
        std::mem::forget(unwatched);
        Ok(Self {
            handle,
            api,
            closing: Some(Closing { shared, received }),
        })
    }

    fn exchange(&self) -> &Closing {
        self.closing.as_ref().expect("the request is open")
    }

    fn wait(&self, step: &str, cancel: &AtomicBool) -> Result<Event> {
        loop {
            if cancel.load(Ordering::Relaxed) {
                bail!("Cancelled.");
            }
            match self.exchange().received.recv_timeout(CANCEL_POLL) {
                Ok(Event::Failed(error)) => return Err(failed(step, error)),
                Ok(Event::Closed) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(CallFailed(format!("{step} was interrupted")).into());
                }
                Ok(event) => return Ok(event),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn send(&self, cancel: &AtomicBool) -> Result<()> {
        let shared = &self.exchange().shared;
        let headers = shared.headers;
        let length = headers.len() as u32;
        let start = if length == 0 {
            null()
        } else {
            headers.cast::<u16>().cast_const()
        };
        let context = shared.context;
        succeeded(
            // SAFETY: The request handle is live and start points to immutable headers
            // retained by Shared until HANDLE_CLOSING; the context is a plain number.
            unsafe { (self.api.send)(self.handle, start, length, null(), 0, 0, context) },
            "WinHttpSendRequest",
        )?;
        let event = self.wait("WinHttpSendRequest", cancel)?;
        ensure!(event == Event::Sent, "Unexpected WinHTTP event {event:?}");
        succeeded(
            // SAFETY: The request handle is live.
            unsafe { (self.api.receive)(self.handle, null_mut()) },
            "WinHttpReceiveResponse",
        )?;
        let event = self.wait("WinHttpReceiveResponse", cancel)?;
        ensure!(
            event == Event::Headers,
            "Unexpected WinHTTP event {event:?}"
        );
        Ok(())
    }

    fn header(&self, query: u32) -> Option<String> {
        let mut bytes = 0u32;
        // SAFETY: The live request handle accepts a null buffer to report the required size;
        // bytes is a valid output pointer for this synchronous query.
        let found = unsafe {
            (self.api.query_headers)(
                self.handle,
                query,
                null(),
                null_mut(),
                &mut bytes,
                null_mut(),
            )
        } != 0;
        if found && bytes == 0 {
            return Some(String::new());
        }
        if !found {
            // SAFETY: GetLastError is read immediately after the failed WinHTTP query.
            if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
                return None;
            }
        }
        if bytes == 0 || bytes as usize > MAX_HEADER_BYTES {
            return None;
        }
        let units = (bytes as usize).div_ceil(size_of::<u16>());
        let mut text = vec![0u16; units];
        let mut actual = bytes;
        // SAFETY: text owns at least the required number of UTF-16 code units and the
        // live request handle writes only within that allocation.
        let found = unsafe {
            (self.api.query_headers)(
                self.handle,
                query,
                null(),
                text.as_mut_ptr().cast(),
                &mut actual,
                null_mut(),
            )
        } != 0;
        if !found {
            return None;
        }
        let units = actual as usize / size_of::<u16>();
        Some(String::from_utf16_lossy(&text[..units]).trim().to_owned())
    }

    fn head(&self) -> Result<ResponseHead> {
        Ok(ResponseHead {
            status: self
                .header(QUERY_STATUS_CODE)
                .and_then(|status| status.parse().ok())
                .context("The response has no status")?,
            content_length: self
                .header(QUERY_CONTENT_LENGTH)
                .and_then(|length| parse_decimal(&length)),
            content_range: self.header(QUERY_CONTENT_RANGE),
        })
    }

    /// Reads the answer's body into `sink` and counts it in `arrived`. It ends with the length
    /// the answer `announced`: what becomes of the connection after that is not asked.
    fn body(
        &self,
        announced: Option<u64>,
        arrived: &mut u64,
        sink: &mut dyn ResponseSink,
        cancel: &AtomicBool,
    ) -> Result<()> {
        while announced.is_none_or(|all| *arrived < all) {
            succeeded(
                // SAFETY: The request handle is live; in async mode WinHTTP reports the
                // available byte count through the registered callback rather than this pointer.
                unsafe { (self.api.query_data)(self.handle, null_mut()) },
                "WinHttpQueryDataAvailable",
            )?;
            let available = match self.wait("WinHttpQueryDataAvailable", cancel)? {
                Event::Available(0) => return Ok(()),
                Event::Available(available) => available,
                event => bail!("Unexpected WinHTTP event {event:?}"),
            };
            let chunk = self.exchange().shared.chunk;
            let wanted = available.min(chunk.len() as u32);
            // SAFETY: chunk is Shared's live buffer and wanted is capped to its length;
            // WinHTTP finishes writing before READ_COMPLETE is delivered.
            succeeded(
                unsafe {
                    (self.api.read_data)(self.handle, chunk.cast::<c_void>(), wanted, null_mut())
                },
                "WinHttpReadData",
            )?;
            match self.wait("WinHttpReadData", cancel)? {
                Event::Read(0) => return Ok(()),
                Event::Read(got) => {
                    ensure!(got <= wanted, "WinHttpReadData returned too much data");
                    // SAFETY: READ_COMPLETE has ended the write, got <= wanted <= chunk.len(),
                    // and Shared keeps this allocation alive until HANDLE_CLOSING.
                    let bytes =
                        unsafe { std::slice::from_raw_parts(chunk.cast::<u8>(), got as usize) };
                    sink.chunk(bytes).map_err(anyhow::Error::msg)?;
                    *arrived += u64::from(got);
                }
                event => bail!("Unexpected WinHTTP event {event:?}"),
            }
        }
        Ok(())
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        // SAFETY: Request uniquely owns this handle; callback state is retained until HANDLE_CLOSING.
        let closed = unsafe { (self.api.close)(self.handle) } != 0;
        if closed
            && let Some(still_open) = self
                .closing
                .take()
                .and_then(|closing| closing.finish(CLOSE_WAIT))
        {
            still_open.finish_in_background();
        }
    }
}

/// Hands the answer to `sink`. A [`CallFailed`] comes only from before the answer.
pub(super) fn stream(
    net: &Net,
    url: &str,
    headers: &[(&str, &str)],
    sink: &mut dyn ResponseSink,
    cancel: &AtomicBool,
) -> Result<()> {
    let mut current = url.to_owned();
    for _ in 0..MAX_REDIRECTS {
        if cancel.load(Ordering::Relaxed) {
            bail!("Cancelled.");
        }
        net.check_url(&current).map_err(anyhow::Error::msg)?;
        let location = {
            let api = api()?;
            let target = Target::parse(&current)?;
            let timeouts = &TIMEOUTS;
            let agent = format!("larpcity-launcher/{}\0", env!("CARGO_PKG_VERSION"));
            let agent: Vec<u16> = agent.encode_utf16().collect();
            // SAFETY: The agent string is NUL-terminated and remains alive for the synchronous open call.
            let session = unsafe {
                (api.open)(
                    agent.as_ptr(),
                    ACCESS_TYPE_AUTOMATIC_PROXY,
                    null(),
                    null(),
                    FLAG_ASYNC,
                )
            };
            succeeded(i32::from(!session.is_null()), "WinHttpOpen")?;
            let session = Handle(session, api);
            // SAFETY: session is the live handle just opened above; all timeout values are plain integers.
            let _ = unsafe {
                (api.set_timeouts)(
                    session.0,
                    timeouts.resolve_ms,
                    timeouts.connect_ms,
                    timeouts.send_ms,
                    timeouts.receive_ms,
                )
            };
            // SAFETY: session is live and target.host is NUL-terminated and owned for the request lifetime.
            let connection =
                unsafe { (api.connect)(session.0, target.host.as_ptr(), target.port, 0) };
            succeeded(i32::from(!connection.is_null()), "WinHttpConnect")
                .with_context(|| format!("Cannot reach {}", target.name))?;
            let connection = Handle(connection, api);
            let request = Request::open(&connection, &target, headers)?;
            request
                .send(cancel)
                .with_context(|| format!("No response from {}", target.name))?;
            let head = request.head()?;
            if matches!(head.status, 301 | 302 | 303 | 307 | 308) {
                Some(
                    request
                        .header(QUERY_LOCATION)
                        .filter(|location| !location.is_empty())
                        .context("The redirect has no Location header")?,
                )
            } else if head.status == 407 {
                // The PC's proxy wants a sign-in, which this launcher has none for.
                return Err(CallFailed("The proxy of this PC asks for a sign-in".into()).into());
            } else if head.status >= 400 {
                bail!(refusal(head.status, host_of(&current)))
            } else {
                sink.head(&head)
                    .map_err(anyhow::Error::msg)
                    .with_context(|| format!("Unexpected response from {}", target.name))?;
                let mut arrived = 0;
                request.body(head.content_length, &mut arrived, sink, cancel).map_err(|error| {
                    if !error.is::<CallFailed>() {
                        return error;
                    }
                    let of = head.content_length.map(|all| format!(" of {all}")).unwrap_or_default();
                    anyhow!(interrupted(&format_args!("{error} after {arrived}{of} bytes")))
                })?;
                None
            }
        };
        if let Some(location) = location {
            current = redirect_url(&current, &location).map_err(anyhow::Error::msg)?;
        } else {
            return Ok(());
        }
    }
    bail!("Too many redirects from {}.", host_of(&current))
}

#[cfg(test)]
#[path = "winhttp_tests.rs"]
mod tests;
