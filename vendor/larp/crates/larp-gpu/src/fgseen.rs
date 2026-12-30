// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether the pictures come to the screen while some of them are generated.
//!
//! With frame generation the screen can stay black while the game goes on behind it: no call fails, and the log has
//! nothing of it. So for some seconds after a generator begins, whichever it is and whoever shows its pictures, a few rows
//! of the game's own picture are read back, and it is looked at what the screen has where the window is. The log has both.
//! If the game had a picture and the screen was black three times, frame generation is switched off and a notice says so.
//!
//! What must not be taken for that:
//! - a black or dark picture of the game's own (a load, a fade, a tunnel by night): it is read before the look and once more after it,
//!   and the look counts only if both are pictures;
//! - a window that lies behind another, or is made small: it is not judged;
//! - a look that is blind on some PC: nothing is switched off before the same look has seen a picture in the window, and if
//!   the screen is as black without a generator, that comes back and is left alone.
//!
//! The way is that of the Hustler AMD contributors (`screen_seen.rs`, GPL-3.0-or-later).

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::task::Poll;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, COLORONCOLOR, ClientToScreen, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GdiFlush, GetDC, HDC, ReleaseDC, SRCCOPY, SelectObject, SetStretchBltMode, StretchBlt,
};
use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetClientRect, IsIconic, WindowFromPoint};

use crate::host::Host;

/// Rows of the game's picture that are read, and which texels of them.
pub(crate) const ROWS: u32 = 9;
const EACH: usize = 8;
/// The screen is looked at in so many places.
const PLACES: [i32; 2] = [64, 36];
/// From one look to the next, and twice that while nothing is generated.
const EVERY: Duration = Duration::from_secs(1);
/// So many looks at the screen, and so many reads of the game's picture for them (it may be black for long).
const LOOKS: u32 = 10;
const READS: u32 = 240;
/// So many black ones of them are no chance.
const BLACK: u32 = 3;
/// A picture of the game's is on the screen by then.
const SHOWN_AFTER: Duration = Duration::from_millis(80);
/// Pictures are being generated as long as the last one is no older.
const RECENT: Duration = Duration::from_millis(500);
/// How long the notice stays.
const NOTICE_FOR: Duration = Duration::from_secs(20);
const NOTICE: &str = "frame generation";

/// How bright a picture is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Light {
    /// Of 255.
    mean: f32,
    /// The part of it that is as good as black.
    dark: f32,
}

impl Light {
    fn of(all: impl Iterator<Item = f32>) -> Option<Light> {
        let (mut count, mut sum, mut dark) = (0u32, 0.0, 0u32);
        for one in all {
            (count, sum, dark) = (count + 1, sum + one, dark + u32::from(one < 10.0));
        }
        (count > 0).then(|| Light { mean: sum / count as f32, dark: dark as f32 / count as f32 })
    }

    /// (A panel of ours over a black picture can still be there.)
    fn black(self) -> bool {
        self.dark > 0.9
    }

    /// Bright enough that it cannot come out as [`Self::black`]: a scene at night says nothing.
    fn picture(self) -> bool {
        self.dark < 0.5
    }
}

impl std::fmt::Display for Light {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:.0} of 255 bright, {:.0}% black", self.mean, self.dark * 100.0)
    }
}

/// A look at an HDR screen has SDR colours, of which the brightest stands for so many nits: the most Windows lets one set.
/// With fewer the same place comes out brighter there, so what is dark there is dark in the game's picture as well.
const WHITE: f32 = 480.0;

/// So many nits on an HDR screen as a look at it has them, of 255.
fn seen_as(nits: f32, white: f32) -> f32 {
    let share = (nits / white).clamp(0.0, 1.0);
    255.0 * if share <= 0.003_130_8 { 12.92 * share } else { 1.055 * share.powf(1.0 / 2.4) - 0.055 }
}

/// The nits of an HDR10 code, 0 to 1 (SMPTE ST 2084).
fn nits(code: f32) -> f32 {
    let part = code.clamp(0.0, 1.0).powf(32.0 / 2523.0);
    10_000.0 * ((part - 0.835_937_5).max(0.0) / (18.851_562 - 18.6875 * part)).powf(8192.0 / 1305.0)
}

/// The primary plane is read before planes::record applies exposure. Only darkening
/// matters here. HDR10 scales nits, the other paths scale codes through gamma 2.2.
fn dimming(hdr: bool, ev: f32) -> f32 {
    let ev = ev.min(0.0);
    if hdr { ev.exp2() } else { (ev / 2.2).exp2() }
}

/// The brightest colour of a texel, of 255, as a look at the screen would have it. `hdr`: ten bits are HDR10's codes, in
/// which a place too dark to see has a tenth of the most.
fn exposed_light(format: DXGI_FORMAT, hdr: bool, texel: &[u8], mul: f32) -> f32 {
    let word = |at: usize| u16::from_le_bytes([texel[at], texel[at + 1]]);
    match format {
        DXGI_FORMAT_R10G10B10A2_UNORM => {
            let all = u32::from(word(0)) | u32::from(word(2)) << 16;
            let most = [0, 10, 20].map(|by| all >> by & 0x3ff).into_iter().max().unwrap_or(0) as f32 / 1023.0;
            if hdr { seen_as(nits(most) * mul, WHITE) } else { 255.0 * most * mul }
        }
        DXGI_FORMAT_R16G16B16A16_FLOAT => {
            // The generators assume linear scRGB (1 is 80 nits), but hdr::apply_swap_chain
            // requests G22 for a float swap chain. Require a picture under both readings.
            let most = mul * [0, 2, 4].map(|at| half(word(at))).into_iter().fold(0.0, f32::max);
            seen_as(80.0 * most, WHITE).min(255.0 * most)
        }
        _ => f32::from(texel[0].max(texel[1]).max(texel[2])) * mul,
    }
}

/// A half float; what is below nought, or no number, is nought.
fn half(bits: u16) -> f32 {
    let (power, part) = (i32::from(bits >> 10 & 31), f32::from(bits & 0x3ff) / 1024.0);
    match power {
        _ if bits & 0x8000 != 0 => 0.0,
        0 => part * 2f32.powi(-14),
        31 => 0.0,
        _ => (1.0 + part) * 2f32.powi(power - 15),
    }
}

/// Frame generation as this module has it, for the threads that ask.
struct State {
    /// It is switched off here.
    off: AtomicBool,
    /// Nothing is switched off any more in this run.
    leave: AtomicBool,
    /// An F10 change and the decision to switch off must take effect in order.
    request: Mutex<u64>,
}

impl State {
    const fn new() -> State {
        State { off: AtomicBool::new(false), leave: AtomicBool::new(false), request: Mutex::new(0) }
    }

    /// The player asked for something else than before: whatever was switched off here is on again, and stays.
    /// True if there was such a thing.
    fn asked_anew(&self) -> bool {
        let mut request = self.request.lock().unwrap_or_else(|e| e.into_inner());
        *request = request.wrapping_add(1);
        let was = self.off.swap(false, Relaxed);
        if was {
            self.leave.store(true, Relaxed);
        }
        was
    }
}

static STATE: State = State::new();

/// Whether frame generation is switched off here.
pub(crate) fn off() -> bool {
    STATE.off.load(Relaxed)
}

/// See [`State::asked_anew`].
pub(crate) fn asked_anew() {
    if STATE.asked_anew() {
        crate::overlay::hide_notice(NOTICE);
        tracing::info!("frame generation: asked for anew after it was switched off for a black screen; it stays as asked now");
    }
}

/// `LARP_FG_BLACK_CHECK`: off unless explicitly enabled. `pretend` takes what is seen of the screen for black while pictures
/// are generated, to try what follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    Off,
    On,
    Pretend,
}

fn asked_in(value: Option<&std::ffi::OsStr>) -> Asked {
    if value.is_some_and(|v| v.to_str().is_some_and(|v| v.trim().eq_ignore_ascii_case("pretend"))) {
        return Asked::Pretend;
    }
    match larp_core::switch::asked_in("LARP_FG_BLACK_CHECK", value) {
        Some(true) => Asked::On,
        _ => Asked::Off,
    }
}

fn asked() -> Asked {
    static ASKED: OnceLock<Asked> = OnceLock::new();
    *ASKED.get_or_init(|| asked_in(std::env::var_os("LARP_FG_BLACK_CHECK").as_deref()))
}

/// What generates: its name, how many to each of the game's, and the game's picture.
type Kind = (&'static str, u32, Picture);

/// The game's picture: its size, its format, and whether ten bits are HDR10's codes.
type Picture = ([u32; 2], DXGI_FORMAT, bool);

/// What is to be done after a look.
#[derive(Debug, PartialEq)]
enum Then {
    Off,
    /// It was not the generator.
    Back,
}

/// When to look, and what follows from it.
#[derive(Default)]
struct Watch {
    kind: Option<Kind>,
    making: bool,
    /// Grows with each change of the two: a look begun before one says nothing after it.
    changes: u32,
    next: Option<Instant>,
    reads: u32,
    looks: u32,
    black: u32,
    /// A picture was seen in the window once: the look is not blind.
    ever: bool,
    /// The generator was switched off here, and that is not settled: how often the screen was black since.
    off: Option<u32>,
}

impl Watch {
    /// A frame of the game's is presented `now`; `made`: what generates, if something does. Whether a look is due.
    fn frame(&mut self, made: Option<Kind>, now: Instant) -> bool {
        if made.is_some() && made != self.kind {
            // (HDR just turned on, a look that saw the screen before may be blind now.)
            self.ever &= self.kind.is_none_or(|was| made.is_some_and(|made| made.2 == was.2));
            (self.kind, self.reads, self.looks, self.black) = (made, 0, 0, 0);
            self.changes = self.changes.wrapping_add(1);
            // (The first pictures are not on the screen yet.)
            self.next = Some(now + EVERY);
        }
        if made.is_some() != self.making {
            self.making = made.is_some();
            self.changes = self.changes.wrapping_add(1);
            self.next = Some(now + EVERY);
        }
        let wanted = if self.making { self.looks < LOOKS } else { !self.ever || self.off.is_some() };
        // A bright picture needs a second read after the screen sample.
        wanted && self.reads <= READS - 2 && self.next.is_none_or(|next| now >= next)
    }

    /// A look is over, or none came of it.
    fn rest(&mut self, now: Instant) {
        self.next = Some(now + if self.making { EVERY } else { 2 * EVERY });
    }

    /// The game's picture before and after a look, and what the screen had: nothing if the window was not free.
    fn judge(&mut self, game: [Light; 2], screen: Option<Light>, leave: bool) -> Option<Then> {
        if !game.iter().all(|l| l.picture()) {
            return None;
        }
        let screen = screen?;
        self.ever |= screen.picture();
        if !self.making {
            let black = self.off.as_mut()?;
            if screen.picture() {
                self.off = None;
                tracing::info!("frame generation: without it there is a picture on the screen again ({screen}); it stays off");
            } else if screen.black() {
                *black += 1;
                if *black >= BLACK {
                    self.off = None;
                    return Some(Then::Back);
                }
            }
            return None;
        }
        self.looks += 1;
        self.black += u32::from(screen.black());
        tracing::info!(
            "frame generation: look {} of {LOOKS}: the screen: {screen}; the game's own picture: {}",
            self.looks,
            game[0]
        );
        if self.black < BLACK {
            return None;
        }
        // (Said once, and the looks end.)
        self.looks = LOOKS;
        if leave || !self.ever {
            let why = if leave {
                "it is left on after it was off once"
            } else {
                "no picture was ever seen in this window, so the look may be blind"
            };
            tracing::warn!("frame generation: the screen stays black although the game has a picture; it stays on: {why}");
            return None;
        }
        // The last allowed read can itself be the third black look.
        self.reads = 0;
        self.off = Some(0);
        Some(Then::Off)
    }
}

/// How far a look is.
#[derive(Default)]
enum Phase {
    #[default]
    Rest,
    /// The game's picture is being read.
    Before,
    /// Its light, and the look at the screen.
    Looking(Light, Receiver<Option<Light>>),
    /// Its light, what the screen had, and the game's picture being read once more.
    After(Light, Option<Light>),
}

/// The card's side of a look, and the screen's; a test has its own.
trait Eyes {
    /// Sends a copy of some rows of the game's picture. False: it cannot be read.
    fn read(&mut self) -> bool;
    /// Only an unfinished copy is pending. A failed read ends the check.
    fn light(&mut self) -> Poll<Option<Light>>;
    /// Looks at the screen on a thread of its own: nothing if the window is not free.
    fn look(&mut self) -> Option<Receiver<Option<Light>>>;
}

#[derive(Default)]
struct Looks {
    watch: Watch,
    target: Option<Target>,
    phase: Phase,
    /// [`Watch::changes`] when this look began.
    of: u32,
    /// The picture cannot be read, or no thread started: no looks any more.
    ended: bool,
}

/// Even before the first generated frame, a picture seen elsewhere cannot vouch for this screen.
#[derive(Clone, Copy, PartialEq)]
struct Target {
    window: usize,
    picture: Picture,
    exposure: f32,
    request: u64,
}

impl Looks {
    fn target(&mut self, target: Target) {
        if let Some(old) = self.target.replace(target) && old != target {
            // Keep the phase until the outstanding copy finishes. Its result no longer counts.
            self.watch = Watch {
                changes: self.watch.changes.wrapping_add(1),
                ever: self.watch.ever && old.window == target.window && old.picture == target.picture,
                off: self.watch.off.map(|_| 0),
                ..Default::default()
            };
        }
    }

    /// One step at a frame of the game's. Nothing here waits.
    fn frame(&mut self, made: Option<Kind>, now: Instant, leave: bool, eyes: &mut impl Eyes) -> Option<Then> {
        if self.ended {
            return None;
        }
        let due = self.watch.frame(made, now);
        match std::mem::take(&mut self.phase) {
            Phase::Rest if due => {
                self.of = self.watch.changes;
                self.watch.reads += 1;
                self.ended = !eyes.read();
                self.phase = Phase::Before;
            }
            Phase::Rest => {}
            Phase::Before => match eyes.light() {
                Poll::Pending => self.phase = Phase::Before,
                Poll::Ready(None) => self.ended = true,
                // (Something else generates since the read, or in another picture: the look would say nothing.)
                Poll::Ready(Some(_)) if self.of != self.watch.changes => {}
                // (The game's own picture is dark: nothing to look for.)
                Poll::Ready(Some(light)) if !light.picture() => self.watch.rest(now),
                Poll::Ready(Some(light)) => match eyes.look() {
                    Some(result) => self.phase = Phase::Looking(light, result),
                    None => self.ended = true,
                },
            },
            // The worker may still be tearing down thread-local state after the
            // sample is ready. Never join it under the presenter lock.
            Phase::Looking(light, result) => match result.try_recv() {
                Err(TryRecvError::Empty) => self.phase = Phase::Looking(light, result),
                Ok(screen @ Some(_)) if self.of == self.watch.changes => {
                    self.watch.reads += 1;
                    self.ended = !eyes.read();
                    self.phase = Phase::After(light, screen);
                }
                // A failed or stale sample cannot use a second GPU copy.
                _ => self.watch.rest(now),
            },
            Phase::After(before, screen) => match eyes.light() {
                Poll::Pending => self.phase = Phase::After(before, screen),
                Poll::Ready(None) => self.ended = true,
                Poll::Ready(Some(after)) => {
                    self.watch.rest(now);
                    if self.of == self.watch.changes {
                        return self.watch.judge([before, after], screen, leave);
                    }
                }
            },
        }
        None
    }
}

/// A list of ours that copies rows of a picture into memory the processor reads.
struct Reader {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    sent: u64,
    /// The memory, for such a picture.
    rows: Option<(ID3D12Resource, Picture)>,
}

// SAFETY: D3D12 objects are free-threaded; the list is used under the lock this is kept in.
unsafe impl Send for Reader {}

pub(crate) fn texel_bytes(format: DXGI_FORMAT) -> u32 {
    if format == DXGI_FORMAT_R16G16B16A16_FLOAT { 8 } else { 4 }
}

pub(crate) fn pitch(size: [u32; 2], format: DXGI_FORMAT) -> u32 {
    (size[0] * texel_bytes(format)).next_multiple_of(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT)
}

impl Reader {
    fn new(device: &ID3D12Device) -> windows::core::Result<Reader> {
        // SAFETY: plain creations.
        unsafe {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            Ok(Reader { allocator, list, fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?, sent: 0, rows: None })
        }
    }

    /// Copies rows of `shown`, such a picture. The rows sent before have been read.
    fn read(&mut self, host: &Host, shown: &crate::resource::HostTexture, picture: Picture) -> windows::core::Result<()> {
        let (size, format, _) = picture;
        let pitch = pitch(size, format);
        if self.rows.as_ref().is_none_or(|(_, of)| *of != picture) {
            self.rows = Some((readback(&host.device, u64::from(pitch * ROWS))?, picture));
        }
        let Some((buffer, ..)) = &self.rows else { return Ok(()) };
        // SAFETY: our list, whose last run has finished; the game's texture, bracketed from the layout it has and back;
        // rows that are in the picture, to where there is room for them; borrowed pointers nobody releases.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            let (read, unread) = crate::barriers::bracket(shown, crate::barriers::ACCESS_COPY_SOURCE);
            crate::barriers::record_textures(&self.list, &read);
            copy_rows(&self.list, &shown.texture, buffer, size, format);
            crate::barriers::record_textures(&self.list, &unread);
            self.list.Close()?;
        }
        // Even before the first generated frame, the copy changes the layout
        // of a picture that compute may still be sampling.
        let reads = [std::ptr::from_ref(shown) as usize];
        host.run_own(&self.list, &self.fence, self.sent + 1, &reads, None)?;
        self.sent += 1;
        Ok(())
    }

    fn light(&self, exposure: f32) -> Poll<Option<Light>> {
        // SAFETY: our fence.
        let done = unsafe { self.fence.GetCompletedValue() };
        rows_when_ready(done, self.sent, || {
            let (buffer, picture) = self.rows.as_ref()?;
            light_of(buffer, *picture, exposure)
        })
    }
}

fn rows_when_ready(done: u64, sent: u64, read: impl FnOnce() -> Option<Light>) -> Poll<Option<Light>> {
    if crate::slfg::fence_device_removed(done) {
        Poll::Ready(None)
    } else if done < sent {
        Poll::Pending
    } else {
        Poll::Ready(read())
    }
}

/// Memory the processor reads.
pub(crate) fn readback(device: &ID3D12Device, bytes: u64) -> windows::core::Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: a plain creation.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut buffer)?;
    }
    buffer.ok_or_else(windows::core::Error::empty)
}

/// # Safety
/// An open list; `picture`, of this size and format, can be copied from there and lives until the list has run, and so does
/// `buffer`, which has room for [`ROWS`] of [`pitch`].
pub(crate) unsafe fn copy_rows(list: &ID3D12GraphicsCommandList, picture: &ID3D12Resource, buffer: &ID3D12Resource, size: [u32; 2], format: DXGI_FORMAT) {
    let pitch = pitch(size, format);
    let from = D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer, used for the call only.
        pResource: unsafe { std::mem::transmute_copy(picture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    };
    for i in 0..ROWS {
        let y = (2 * i + 1) * size[1] / (2 * ROWS);
        let footprint = D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: size[0], Height: 1, Depth: 1, RowPitch: pitch };
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: u64::from(pitch * i), Footprint: footprint },
            },
        };
        let part = D3D12_BOX { left: 0, top: y, front: 0, right: size[0], bottom: y + 1, back: 1 };
        // SAFETY: the caller's word.
        unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, Some(&part)) };
    }
}

/// How bright the rows in `buffer` are, which the card has written.
fn light_of(buffer: &ID3D12Resource, (size, format, hdr): Picture, exposure: f32) -> Option<Light> {
    let mul = dimming(hdr, exposure);
    let (pitch, texel) = (pitch(size, format) as usize, texel_bytes(format) as usize);
    let bytes = pitch * ROWS as usize;
    let mut mapped = std::ptr::null_mut();
    // SAFETY: the whole of a readback buffer of ours, which nobody writes now; unmapped once it was read.
    unsafe {
        buffer.Map(0, Some(&D3D12_RANGE { Begin: 0, End: bytes }), Some(&mut mapped)).ok()?;
        if mapped.is_null() {
            buffer.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            return None;
        }
        let all = std::slice::from_raw_parts(mapped.cast::<u8>(), bytes);
        let row = size[0] as usize * texel;
        let light = Light::of(all.chunks(pitch).flat_map(|r| r[..row].chunks_exact(texel).step_by(EACH)).map(|t| exposed_light(format, hdr, t, mul)));
        buffer.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        light
    }
}

/// Some versions of user32 have no thread DPI setting, or know only the first per-monitor mode.
fn user32(name: &std::ffi::CStr) -> windows_sys::Win32::Foundation::FARPROC {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    // SAFETY: both names are terminated. The window calls here keep user32 loaded.
    unsafe {
        let dll = GetModuleHandleA(c"user32.dll".as_ptr().cast());
        if dll.is_null() { None } else { GetProcAddress(dll, name.as_ptr().cast()) }
    }
}

fn set_thread_dpi(context: isize) -> isize {
    type Set = unsafe extern "system" fn(isize) -> isize;
    static SET: OnceLock<Option<Set>> = OnceLock::new();
    let set = SET.get_or_init(|| {
        let call = user32(c"SetThreadDpiAwarenessContext")?;
        // SAFETY: user32 takes and returns a pointer-sized DPI context.
        Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, Set>(call) })
    });
    // SAFETY: the caller passes a documented context or the one returned by user32 on this thread.
    set.map_or(0, |set| unsafe { set(context) })
}

fn thread_is_per_monitor() -> bool {
    const DPI_AWARENESS_PER_MONITOR_AWARE: i32 = 2;
    type Awareness = unsafe extern "system" fn(isize) -> i32;
    let Some(get) = user32(c"GetThreadDpiAwarenessContext") else { return false };
    let Some(awareness) = user32(c"GetAwarenessFromDpiAwarenessContext") else { return false };
    // SAFETY: the getter returns a pointer-sized context. The second call takes it and returns a DPI_AWARENESS.
    unsafe {
        let context = get();
        let awareness = std::mem::transmute::<unsafe extern "system" fn() -> isize, Awareness>(awareness);
        context != 0 && awareness(context) == DPI_AWARENESS_PER_MONITOR_AWARE
    }
}

/// The window queries and the screen copy must agree on pixels. Skip the look without per-monitor awareness.
fn with_screen_dpi<T>(per_monitor: bool, set: &dyn Fn(isize) -> isize, look: impl FnOnce() -> Option<T>) -> Option<T> {
    const PER_MONITOR_V2: isize = -4;
    const PER_MONITOR: isize = -3;
    struct Restore<'a> {
        set: &'a dyn Fn(isize) -> isize,
        was: isize,
    }
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            (self.set)(self.was);
        }
    }
    if per_monitor {
        return look();
    }
    for context in [PER_MONITOR_V2, PER_MONITOR] {
        let was = set(context);
        if was != 0 {
            let _restore = Restore { set, was };
            return look();
        }
    }
    None
}

/// Client bounds on the screen in the calling thread's coordinates.
fn client(window: HWND) -> Option<RECT> {
    let mut inside = RECT::default();
    let mut at = POINT::default();
    // SAFETY: both outputs are writable and a failed query discards the look.
    unsafe {
        GetClientRect(window, &mut inside).ok()?;
        if inside.right <= 0 || inside.bottom <= 0 || !ClientToScreen(window, &mut at).as_bool() {
            return None;
        }
    }
    Some(RECT { left: at.x, top: at.y, right: at.x.checked_add(inside.right)?, bottom: at.y.checked_add(inside.bottom)? })
}

/// Check the middle and corners of the same area that GDI will copy.
fn free(window: HWND, area: RECT) -> bool {
    // SAFETY: plain questions about windows.
    unsafe {
        let root = GetAncestor(window, GA_ROOT);
        if root.is_invalid() {
            return false;
        }
        // Each fraction is inside the client, including on screens left of the primary one.
        let part = |a: i32, b: i32, n: i64| a + (i64::from(b - a) * n / 8) as i32;
        [[1, 1], [7, 1], [4, 4], [1, 7], [7, 7]].into_iter().all(|[x, y]| {
            let point = POINT { x: part(area.left, area.right, x), y: part(area.top, area.bottom, y) };
            GetAncestor(WindowFromPoint(point), GA_ROOT) == root
        })
    }
}

/// How bright the screen is where the inside of the window lies. (It takes some milliseconds, for Windows puts the picture
/// together for it: nothing for a thread that shows any.)
fn on_screen(window: HWND) -> Option<Light> {
    // SAFETY: plain calls; the screen's context goes back here.
    unsafe {
        if IsIconic(window).as_bool() {
            return None;
        }
        let area = client(window)?;
        if !free(window, area) {
            return None;
        }
        let at = POINT { x: area.left, y: area.top };
        let size = [area.right.checked_sub(area.left)?, area.bottom.checked_sub(area.top)?];
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let light = light_in(screen, at, size);
        ReleaseDC(None, screen);
        light
    }
}

/// How bright this part of what `from` shows is, by a small copy of it; nothing if any step fails.
fn light_in(from: HDC, at: POINT, size: [i32; 2]) -> Option<Light> {
    let [across, down] = PLACES;
    // SAFETY: plain calls; what is made here goes here, and the texels are read before their picture goes.
    unsafe {
        let ours = CreateCompatibleDC(Some(from));
        if ours.is_invalid() {
            return None;
        }
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: across,
            biHeight: -down,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
        let mut texels = std::ptr::null_mut();
        let mut light = None;
        if let Ok(picture) = CreateDIBSection(Some(ours), &info, DIB_RGB_COLORS, &mut texels, None, 0) {
            let before = SelectObject(ours, picture.into());
            SetStretchBltMode(ours, COLORONCOLOR);
            // (Not selected, the picture is not what the copy goes to.)
            let copied = !before.is_invalid()
                && StretchBlt(ours, 0, 0, across, down, Some(from), at.x, at.y, size[0], size[1], SRCCOPY).as_bool();
            light = light_drawn(copied, || GdiFlush().as_bool(), texels.cast(), (across * down * 4) as usize);
            SelectObject(ours, before);
            let _ = DeleteObject(picture.into());
        }
        let _ = DeleteDC(ours);
        light
    }
}

/// How bright a picture is that GDI was to draw: if it `copied`, and once `finished` says that all of it is done. GDI may
/// keep calls back, and until they are done the picture is as black as it was made: without both that is no look, not a
/// black screen.
///
/// # Safety
/// `texels` is null or has so many `bytes`, which nobody writes any more once `finished` has said so.
unsafe fn light_drawn(copied: bool, finished: impl FnOnce() -> bool, texels: *const u8, bytes: usize) -> Option<Light> {
    if !copied || texels.is_null() || !finished() {
        return None;
    }
    // SAFETY: the caller's word.
    let all = unsafe { std::slice::from_raw_parts(texels, bytes) };
    Light::of(all.chunks_exact(4).map(|t| f32::from(t[0].max(t[1]).max(t[2]))))
}

/// [`Eyes`] for a frame of the game's.
struct Real<'a> {
    host: &'a Host,
    reader: &'a mut Option<Reader>,
    shown: &'a crate::resource::HostTexture,
    picture: Picture,
    window: HWND,
    exposure: f32,
}

impl Eyes for Real<'_> {
    fn read(&mut self) -> bool {
        let sent = (|| {
            if self.reader.is_none() {
                *self.reader = Some(Reader::new(&self.host.device)?);
            }
            self.reader.as_mut().map_or(Ok(()), |r| r.read(self.host, self.shown, self.picture))
        })();
        if let Err(why) = &sent {
            tracing::warn!("frame generation: whether its pictures reach the screen is not looked at (the game's picture cannot be read: {why})");
        }
        sent.is_ok()
    }

    fn light(&mut self) -> Poll<Option<Light>> {
        let rows = self.reader.as_ref().map_or(Poll::Ready(None), |r| r.light(self.exposure));
        if rows == Poll::Ready(None) {
            tracing::warn!("frame generation: the screen check stopped because the copied rows could not be read (said once)");
        }
        rows
    }

    fn look(&mut self) -> Option<Receiver<Option<Light>>> {
        let window = self.window.0 as usize;
        let pretend = asked() == Asked::Pretend && !off();
        let (send, result) = mpsc::channel();
        let look = move || {
            larp_tracy::thread_name("larp: looks at the screen");
            std::thread::sleep(SHOWN_AFTER);
            let window = HWND(window as *mut _);
            let light = with_screen_dpi(thread_is_per_monitor(), &set_thread_dpi, || on_screen(window));
            // (Whether the look sees anything there has to be found out all the same.)
            let sample = light.map(|l| if pretend && PRETEND_FROM.swap(true, Relaxed) { Light { mean: 0.0, dark: 1.0 } } else { l });
            let _ = send.send(sample);
        };
        drop(std::thread::Builder::new().name("larp-fg-look".into()).spawn(look).ok()?);
        Some(result)
    }
}

/// `pretend`: the first look says what it saw.
static PRETEND_FROM: AtomicBool = AtomicBool::new(false);

struct Kept {
    looks: Looks,
    reader: Option<Reader>,
    /// [`crate::dlssfg::made_so_far`] as of the last frame, and when a picture was generated last.
    made: u64,
    more: Option<Instant>,
    notice_ends: Option<Instant>,
}

static KEPT: Mutex<Kept> =
    Mutex::new(Kept { looks: Looks { watch: WATCH, target: None, phase: Phase::Rest, of: 0, ended: false }, reader: None, made: 0, more: None, notice_ends: None });
const WATCH: Watch = Watch {
    kind: None, making: false, changes: 0, next: None, reads: 0, looks: 0, black: 0, ever: false, off: None,
};

/// The game presents `shown`, a picture of this size and format, in `window`; whoever generates has not begun with it.
/// Under the presenter's lock.
pub(crate) fn frame(host: &Host, shown: &crate::resource::HostTexture, size: [u32; 2], format: DXGI_FORMAT, window: HWND) {
    if !crate::dlssfg::asked_by_the_player() || asked() == Asked::Off {
        return;
    }
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let kept = &mut *kept;
    let now = Instant::now();
    if kept.notice_ends.is_some_and(|ends| now >= ends) {
        kept.notice_ends = None;
        crate::overlay::hide_notice(NOTICE);
    }
    let (made, streamline, by) = crate::dlssfg::made_so_far();
    if made != std::mem::replace(&mut kept.made, made) || streamline {
        kept.more = Some(now);
    }
    let making = kept.more.is_some_and(|more| now.saturating_duration_since(more) < RECENT);
    if !off() {
        // (The player asked for it anew.)
        kept.looks.watch.off = None;
    }
    let picture = (size, format, crate::hdr::hdr_active());
    // Lock order: presenter, KEPT, request. Release request before any host call.
    let request = *STATE.request.lock().unwrap_or_else(|e| e.into_inner());
    let exposure = crate::planes::exposure_ev();
    kept.looks.target(Target { window: window.0 as usize, picture, exposure, request });
    let kind = making.then_some((by.0, by.1, picture));
    let mut eyes = Real { host, reader: &mut kept.reader, shown, picture, window, exposure };
    match kept.looks.frame(kind, now, STATE.leave.load(Relaxed), &mut eyes) {
        None => {}
        Some(Then::Off) => {
            // The generator still names the last present until switch runs below us.
            // An F10 change during this look must also win over its notice.
            // Take request before the overlay's notice lock.
            let panel = notice();
            let current = STATE.request.lock().unwrap_or_else(|e| e.into_inner());
            if *current != request {
                return;
            }
            STATE.off.store(true, Relaxed);
            crate::overlay::show_notice(NOTICE, panel);
            drop(current);
            tracing::warn!(
                "frame generation: the screen stayed black {BLACK} times while the game had a picture ({}, {} generated to each \
                 frame, {}x{} format {}); it is switched off (LARP_FG_BLACK_CHECK=0 leaves it on)",
                by.0, by.1, size[0], size[1], format.0
            );
            kept.notice_ends = Some(now + NOTICE_FOR);
        }
        Some(Then::Back) => {
            STATE.off.store(false, Relaxed);
            STATE.leave.store(true, Relaxed);
            tracing::warn!("frame generation: the screen is as black without it; it comes back, and is not switched off any more");
            kept.notice_ends = None;
            crate::overlay::hide_notice(NOTICE);
        }
    }
}

fn notice() -> crate::overlay::Panel {
    use crate::overlay::{Band, Panel, Row, Span, Tone};
    let row = |key: &str, tone| {
        let text = larp_core::i18n::text(key).to_owned();
        Row { band: Band::Plain, spans: vec![Span { column: 1, text, tone }] }
    };
    let rows = vec![row("overlay.fg_black", Tone::Later), row("overlay.fg_black_help", Tone::Dim)];
    let width = rows.iter().map(|r| larp_core::i18n::display_width(&r.spans[0].text)).max().unwrap_or(0);
    Panel { columns: width as u16 + 2, rows }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(format: DXGI_FORMAT, hdr: bool, texel: &[u8]) -> f32 {
        exposed_light(format, hdr, texel, 1.0)
    }

    const SCENE: Light = Light { mean: 90.0, dark: 0.1 };
    const NIGHT: Light = Light { mean: 9.0, dark: 0.8 };
    const NOTHING: Light = Light { mean: 0.0, dark: 1.0 };
    const PICTURE: Picture = ([2560, 1440], DXGI_FORMAT_R8G8B8A8_UNORM, false);
    const KIND: Kind = ("FSR", 1, PICTURE);
    const OTHER: Kind = ("DLSS", 2, PICTURE);

    /// A watch that has seen a picture, with something that generates.
    fn watch() -> Watch {
        let mut w = Watch { ever: true, ..Default::default() };
        assert!(!w.frame(Some(KIND), Instant::now()));
        w
    }

    /// The end of a look at a game that has a picture.
    fn look(w: &mut Watch, screen: Light) -> Option<Then> {
        w.judge([SCENE; 2], Some(screen), false)
    }

    #[test]
    fn a_look_only_counts_for_the_window_and_request_it_began_with() {
        let first = Target { window: 1, picture: PICTURE, exposure: 0.0, request: 1 };
        for next in [
            Target { window: 2, ..first },
            Target { picture: (PICTURE.0, DXGI_FORMAT_R10G10B10A2_UNORM, true), ..first },
            Target { request: 2, ..first },
            Target { exposure: -2.0, ..first },
            first,
        ] {
            let mut l = Looks::default();
            l.target(first);
            // A picture before generation, then two black looks and a third awaiting its rows.
            assert_eq!(look(&mut l.watch, SCENE), None);
            let now = Instant::now();
            l.watch.frame(Some(KIND), now);
            assert_eq!([NOTHING; 2].map(|s| look(&mut l.watch, s)), [None, None]);
            l.of = l.watch.changes;
            l.phase = Phase::After(SCENE, Some(NOTHING));
            l.target(next);
            let mut told = Told { game: SCENE, screen: Some(NOTHING), reads: 0 };
            let result = l.frame(Some((KIND.0, KIND.1, next.picture)), now, false, &mut told);
            assert_eq!(result, (next == first).then_some(Then::Off));
            assert_eq!(l.watch.ever, next.window == first.window && next.picture == first.picture);
        }
    }

    #[test]
    fn darkening_the_primary_plane_does_not_count_as_a_black_screen() {
        // Code 16 becomes 8.52 at -2 EV in the SDR plane shader.
        for (ev, expected) in [(-2.0, None), (0.0, Some(Then::Off))] {
            let code = exposed_light(PICTURE.1, false, &[16; 4], dimming(false, ev));
            let game = Light::of([code].into_iter()).expect("one texel");
            let mut w = watch();
            assert_eq!([(); 3].map(|_| w.judge([game; 2], Some(NOTHING), false)), [None, None, expected]);
        }
    }

    #[test]
    fn a_dim_float_primary_must_be_visible_in_the_swap_chains_colour_space() {
        // Half 1/32 is scRGB 2.5 nits but only code 8 when presented as G22.
        // Half 1/16 clears the threshold even in G22, until exposure dims it.
        let format = DXGI_FORMAT_R16G16B16A16_FLOAT;
        for (bits, ev, visible) in [(0x2800u16, 0.0, false), (0x2c00, 0.0, true), (0x2c00, -2.0, false)] {
            let texel = [bits.to_le_bytes(); 4].concat();
            let code = exposed_light(format, false, &texel, dimming(false, ev));
            let game = Light::of([code].into_iter()).expect("one texel");
            let mut w = watch();
            let looks = [(); 3].map(|_| w.judge([game; 2], Some(NOTHING), false));
            assert_eq!(looks, [None, None, visible.then_some(Then::Off)], "{bits:#x} at {ev} EV");
        }
    }

    #[test]
    fn hdr_exposure_scales_nits_before_comparing_with_the_screen() {
        // PQ code 220 is 3.08 nits. At -2 EV it becomes 0.77 nits,
        // about code 5 at 480 nits white. Applying SDR gamma would give 11.
        let code = |ev| exposed_light(DXGI_FORMAT_R10G10B10A2_UNORM, true, &220u32.to_le_bytes(), dimming(true, ev));
        assert!((18.0..19.0).contains(&code(0.0)));
        assert!((5.0..6.0).contains(&code(-2.0)));
    }

    #[test]
    fn a_screen_that_is_black_three_times_switches_it_off() {
        let mut w = watch();
        assert_eq!([NOTHING, SCENE, NOTHING, SCENE].map(|l| look(&mut w, l)), [None, None, None, None]);
        assert_eq!(look(&mut w, NOTHING), Some(Then::Off));
        // Without it there is a picture again, and that is the end of it.
        assert!(!w.frame(None, Instant::now()));
        assert_eq!([NOTHING, SCENE].map(|l| look(&mut w, l)), [None, None]);
        assert_eq!(w.off, None);
        assert!(!w.frame(None, Instant::now() + 9 * EVERY), "no more looks");
    }

    #[test]
    fn a_black_or_dark_picture_of_the_games_own_is_nothing() {
        let mut w = watch();
        // A load, a scene at night, a fade that began or ended while it was looked.
        for game in [[NOTHING; 2], [NIGHT; 2], [SCENE, NOTHING], [NOTHING, SCENE], [SCENE, NIGHT]] {
            assert!((0..9).all(|_| w.judge(game, Some(NOTHING), false).is_none()), "{game:?}");
        }
        // Nor is a window another one lies over.
        assert!((0..9).all(|_| w.judge([SCENE; 2], None, false).is_none()));
        assert_eq!((w.looks, w.black), (0, 0));
        // Nor a dark screen that is not black.
        assert!((0..9).all(|_| look(&mut w, NIGHT).is_none()) && w.black == 0);
    }

    #[test]
    fn nothing_is_switched_off_by_a_look_that_may_be_blind_or_after_it_was_left() {
        let mut blind = watch();
        blind.ever = false;
        assert!((0..9).all(|_| look(&mut blind, NOTHING).is_none()));
        let mut left = watch();
        assert!((0..9).all(|_| left.judge([SCENE; 2], Some(NOTHING), true).is_none()));
        // One picture seen, with a generator or without, and the look counts.
        let mut seen = watch();
        seen.ever = false;
        assert_eq!([SCENE, NOTHING, NOTHING, NOTHING].map(|l| look(&mut seen, l)), [None, None, None, Some(Then::Off)]);
    }

    #[test]
    fn a_picture_of_another_kind_has_to_be_seen_first() {
        // Another generator does not matter to the look; HDR may.
        let mut w = watch();
        assert!(!w.frame(Some(OTHER), Instant::now()) && w.ever);
        assert!(!w.frame(Some((OTHER.0, OTHER.1, (PICTURE.0, DXGI_FORMAT_R10G10B10A2_UNORM, true))), Instant::now()) && !w.ever);
        assert!((0..9).all(|_| look(&mut w, NOTHING).is_none()));
    }

    /// A picture that has so many places at so many nits, as the game has it in eight bits, in HDR10's and in
    /// floats, and as a look at the screen has it.
    fn seen(places: &[(usize, f32)]) -> [(Light, Light); 5] {
        let of = |one: &dyn Fn(f32) -> f32| Light::of(places.iter().flat_map(|&(n, nits)| std::iter::repeat_n(one(nits), n))).expect("places");
        let ten = |nits: f32| {
            let power = (nits / 10_000.0).powf(1305.0 / 8192.0);
            let code = ((0.835_937_5 + 18.851_562 * power) / (1.0 + 18.6875 * power)).powf(2523.0 / 32.0);
            light(DXGI_FORMAT_R10G10B10A2_UNORM, true, &((code * 1023.0).round() as u32).to_le_bytes())
        };
        // (Whole powers of two are enough of a half float: never brighter than it is.)
        let float = |nits: f32| {
            let bits = if nits <= 0.0 { 0 } else { (((nits / 80.0).log2().floor() as i32 + 15).clamp(0, 30) as u16) << 10 };
            light(DXGI_FORMAT_R16G16B16A16_FLOAT, true, &[bits.to_le_bytes(); 4].concat())
        };
        let eight = |nits: f32| light(DXGI_FORMAT_R8G8B8A8_UNORM, false, &[seen_as(nits, 100.0) as u8; 4]);
        let screen = |white: f32| of(&move |nits| seen_as(nits, white).floor());
        [(of(&eight), screen(100.0)), (of(&ten), screen(80.0)), (of(&ten), screen(200.0)), (of(&ten), screen(480.0)), (of(&float), screen(480.0))]
    }

    /// What is dark in a game although the generator does its work: none of it may switch it off, in HDR or without.
    #[test]
    fn nothing_dark_in_the_game_sets_it_off() {
        for (name, places) in [
            ("a black loading screen with a turning sign", vec![(990, 0.0), (10, 90.0)]),
            ("a loading screen with a picture", vec![(300, 0.0), (700, 40.0)]),
            ("a tunnel by night, its lamps far apart", vec![(500, 0.2), (420, 0.7), (50, 1.3), (30, 300.0)]),
            ("a tunnel by night, lit by the car", vec![(300, 0.3), (250, 0.9), (400, 1.6), (50, 60.0)]),
            ("a tunnel by night, just as bright as is asked for", vec![(499, 0.0), (501, 1.7)]),
            ("a cutscene's black bars", vec![(256, 0.0), (600, 8.0), (144, 120.0)]),
            ("a cutscene's black bars by night", vec![(256, 0.0), (500, 0.6), (200, 2.0), (44, 90.0)]),
            ("a bright day", vec![(100, 5.0), (600, 90.0), (300, 900.0)]),
        ] {
            for (n, (game, screen)) in seen(&places).into_iter().enumerate() {
                let mut w = watch();
                assert!((0..20).all(|_| w.judge([game; 2], Some(screen), false).is_none()), "{name}, {n}: {game}; {screen}");
                assert_eq!(w.black, 0, "{name}, {n}: {game}; {screen}");
            }
        }
        // The same looks do see it where the screen has nothing.
        for (game, _) in seen(&[(256, 0.0), (600, 8.0), (144, 120.0)]) {
            let mut w = watch();
            assert_eq!([NOTHING; 3].map(|l| w.judge([game; 2], Some(l), false)), [None, None, Some(Then::Off)], "{game}");
        }
    }

    /// The picture goes to black and comes back, however long that takes and whenever the look is. (Black for less than a
    /// tenth of a second can lie between the two reads: one of the three it takes, from looks a second apart.)
    #[test]
    fn a_fade_does_not_set_it_off() {
        let scene = [(1, 0.5), (7, 40.0), (2, 200.0)];
        // Milliseconds: from bright to black, black, and to bright again.
        for (down, black, up) in [(100, 120, 100), (300, 100, 300), (500, 1000, 500), (2000, 3000, 1000), (0, 400, 0), (30, 120, 30)] {
            let bright = |at: i32| {
                let left = if at < down { (down - at) as f32 / down as f32 } else { ((at - down - black).max(0) as f32 / up.max(1) as f32).min(1.0) };
                if at < 0 { 1.0 } else { left * left }
            };
            let at = |at: i32, which: usize| seen(&scene.map(|(n, nits)| (n, nits * bright(at))))[which];
            for which in 0..5 {
                let mut w = watch();
                for begun in (-150..down + black + up + 50).step_by(10) {
                    // The screen has what the game had two frames before, and is looked at 80 ms after the first read; the
                    // second read comes a frame later.
                    let (before, screen, after) = (at(begun, which).0, at(begun + 80 - 33, which).1, at(begun + 97, which).0);
                    assert_eq!(w.judge([before, after], Some(screen), false), None);
                }
                assert_eq!(w.black, 0, "{down}, {black}, {up} ms, {which}");
            }
        }
    }

    #[test]
    fn if_it_was_not_the_generator_that_comes_back() {
        let mut w = watch();
        w.reads = READS;
        assert_eq!([NOTHING; 3].map(|l| look(&mut w, l)), [None, None, Some(Then::Off)]);
        let start = Instant::now();
        assert!(!w.frame(None, start) && w.frame(None, start + EVERY), "it is looked at without it");
        // (The game loads meanwhile: that does not bring it back.)
        assert!((0..9).all(|_| w.judge([NOTHING; 2], Some(NOTHING), false).is_none()));
        assert_eq!([NOTHING; 3].map(|l| look(&mut w, l)), [None, None, Some(Then::Back)]);
        assert_eq!(w.off, None);
    }

    #[test]
    fn it_looks_ten_times_and_again_when_something_else_generates() {
        let (mut w, start) = (watch(), Instant::now() + EVERY);
        assert!(w.frame(Some(KIND), start + EVERY));
        for _ in 0..LOOKS {
            assert_eq!(look(&mut w, SCENE), None);
        }
        assert!(!w.frame(Some(KIND), start + 9 * EVERY));
        // A menu, where nothing is generated, begins nothing anew.
        assert!(!w.frame(None, start + 20 * EVERY) && !w.frame(None, start + 30 * EVERY));
        assert!(!w.frame(Some(KIND), start + 31 * EVERY) && !w.frame(Some(KIND), start + 40 * EVERY));
        assert!(!w.frame(Some(OTHER), start + 41 * EVERY) && w.frame(Some(OTHER), start + 42 * EVERY));
    }

    #[test]
    fn a_game_that_stays_black_for_long_is_not_read_for_ever() {
        let mut w = watch();
        w.reads = READS;
        assert!(!w.frame(Some(KIND), Instant::now() + 9 * EVERY));
    }

    /// A card and a screen of which each has what it is told.
    struct Told {
        game: Light,
        screen: Option<Light>,
        reads: u32,
    }

    impl Eyes for Told {
        fn read(&mut self) -> bool {
            self.reads += 1;
            true
        }

        fn light(&mut self) -> Poll<Option<Light>> {
            Poll::Ready(Some(self.game))
        }

        fn look(&mut self) -> Option<Receiver<Option<Light>>> {
            let (send, result) = mpsc::channel();
            send.send(self.screen).expect("receiver still here");
            Some(result)
        }
    }

    /// Frames of the game's until a look has come to its end or began none.
    fn one_look(l: &mut Looks, told: &mut Told, now: &mut Instant, after: Light) -> Option<Then> {
        *now += 2 * EVERY;
        let before = told.game;
        for _ in 0..4 {
            let then = l.frame(Some(KIND), *now, false, told);
            match &l.phase {
                Phase::Rest => {
                    told.game = before;
                    return then;
                }
                // (The game's picture changes while the screen is looked at.)
                Phase::Looking(..) => told.game = after,
                _ => {}
            }
        }
        panic!("a look without an end");
    }

    #[test]
    fn a_failed_read_ends_the_check_instead_of_mapping_on_every_present() {
        struct Rows(u64);
        impl Eyes for Rows {
            fn read(&mut self) -> bool {
                panic!("reused the list after a failed read")
            }
            fn light(&mut self) -> Poll<Option<Light>> {
                rows_when_ready(self.0, 7, || None)
            }
            fn look(&mut self) -> Option<Receiver<Option<Light>>> {
                panic!("sampled the screen without a picture")
            }
        }

        assert_eq!(rows_when_ready(6, 7, || panic!("still in flight")), Poll::Pending);
        assert_eq!(rows_when_ready(7, 7, || Some(SCENE)), Poll::Ready(Some(SCENE)));
        assert_eq!(rows_when_ready(u64::MAX, 7, || panic!("device removed")), Poll::Ready(None));
        for phase in [Phase::Before, Phase::After(SCENE, Some(NOTHING))] {
            let mut l = Looks { phase, ..Default::default() };
            let now = Instant::now();
            assert_eq!(l.frame(None, now, false, &mut Rows(6)), None);
            assert!(!l.ended);
            assert_eq!(l.frame(None, now, false, &mut Rows(7)), None);
            assert!(l.ended);
            assert_eq!(l.frame(None, now + EVERY, false, &mut Rows(7)), None);
            assert_eq!((l.watch.looks, l.watch.black), (0, 0));
        }
    }

    #[test]
    fn a_look_reserves_both_reads_even_before_generation_starts() {
        for (used, expected) in [(READS - 2, 1), (READS - 1, 0)] {
            let mut looks = Looks::default();
            looks.watch.reads = used;
            let mut told = Told { game: SCENE, screen: Some(SCENE), reads: 0 };
            assert_eq!(looks.frame(None, Instant::now(), false, &mut told), None);
            assert_eq!(told.reads, expected, "after {used} reads");
        }
    }

    #[test]
    fn a_look_reads_the_games_picture_before_and_after_it() {
        let mut now = Instant::now();
        let mut l = Looks { watch: Watch { ever: true, ..Default::default() }, ..Default::default() };
        let mut told = Told { game: SCENE, screen: Some(NOTHING), reads: 0 };
        assert_eq!(l.frame(Some(KIND), now, false, &mut told), None);
        // The game goes black under the look, nine times: a fade.
        assert!((0..9).all(|_| one_look(&mut l, &mut told, &mut now, NOTHING).is_none()));
        assert_eq!((told.reads, l.watch.looks), (18, 0));
        // The game is black: the screen is not even looked at.
        told.game = NOTHING;
        assert!((0..9).all(|_| one_look(&mut l, &mut told, &mut now, NOTHING).is_none()));
        assert_eq!(told.reads, 27);
        told.game = SCENE;
        assert_eq!([(); 3].map(|()| one_look(&mut l, &mut told, &mut now, SCENE)), [None, None, Some(Then::Off)]);
    }

    #[test]
    fn a_look_that_began_with_another_generator_says_nothing() {
        // The other one begins while the game's picture is read, where the screen is not even looked at, or while it is.
        for looking in [false, true] {
            let mut now = Instant::now();
            let mut l = Looks { watch: Watch { ever: true, ..Default::default() }, ..Default::default() };
            let mut told = Told { game: SCENE, screen: Some(NOTHING), reads: 0 };
            assert_eq!(l.frame(Some(KIND), now, false, &mut told), None);
            now += EVERY;
            assert_eq!(l.frame(Some(KIND), now, false, &mut told), None);
            assert!(matches!(l.phase, Phase::Before));
            if looking {
                assert_eq!(l.frame(Some(KIND), now, false, &mut told), None);
                assert!(matches!(l.phase, Phase::Looking(..)));
            }
            assert_eq!(l.frame(Some(OTHER), now, false, &mut told), None);
            assert!(matches!(l.phase, Phase::Rest));
            assert_eq!((told.reads, l.watch.looks, l.watch.black), (1, 0, 0));
            // The next look is the other one's.
            told.screen = Some(SCENE);
            now += EVERY;
            for _ in 0..4 {
                assert_eq!(l.frame(Some(OTHER), now, false, &mut told), None);
            }
            assert_eq!((told.reads, l.watch.looks), (3, 1));
        }
    }

    #[test]
    fn the_presenter_can_take_a_sample_before_the_worker_exits() {
        for sample in [None, Some(SCENE)] {
            let (send, result) = mpsc::channel();
            let mut l = Looks { phase: Phase::Looking(SCENE, result), ..Default::default() };
            let mut told = Told { game: SCENE, screen: None, reads: 0 };
            let now = Instant::now();
            assert_eq!(l.frame(None, now, false, &mut told), None);
            assert!(matches!(l.phase, Phase::Looking(..)));
            assert_eq!(told.reads, 0);
            if let Some(screen) = sample {
                send.send(Some(screen)).expect("still looking");
                assert_eq!(l.frame(None, now, false, &mut told), None);
                assert!(matches!(l.phase, Phase::After(..)));
                assert_eq!(told.reads, 1);
                drop(send);
            } else {
                drop(send);
                assert_eq!(l.frame(None, now, false, &mut told), None);
                assert!(matches!(l.phase, Phase::Rest));
                assert_eq!(told.reads, 0);
            }
        }
    }

    #[test]
    fn a_look_that_failed_is_none_and_not_a_black_one() {
        let mut now = Instant::now();
        let mut l = Looks { watch: Watch { ever: true, ..Default::default() }, ..Default::default() };
        let mut told = Told { game: SCENE, screen: None, reads: 0 };
        assert_eq!(l.frame(Some(KIND), now, false, &mut told), None);
        assert!((0..9).all(|_| one_look(&mut l, &mut told, &mut now, SCENE).is_none()));
        assert_eq!((told.reads, l.watch.looks, l.watch.black), (9, 0, 0));
        let no_context = with_screen_dpi(false, &|_| 0, || panic!("sampled without a per-monitor context"));
        assert_eq!(no_context, None);
        // Two black ones and failed ones between them are not three.
        for screen in [Some(NOTHING), no_context, Some(NOTHING), no_context, no_context] {
            told.screen = screen;
            assert_eq!(one_look(&mut l, &mut told, &mut now, SCENE), None, "{screen:?}");
        }
        assert_eq!((l.watch.looks, l.watch.black), (2, 2));
        told.screen = Some(NOTHING);
        assert_eq!(one_look(&mut l, &mut told, &mut now, SCENE), Some(Then::Off));
    }

    #[test]
    fn the_look_uses_per_monitor_pixels_and_puts_the_thread_back() {
        use std::cell::Cell;

        let already_aware = with_screen_dpi(true, &|_| panic!("changed a per-monitor context"), || Some(SCENE));
        assert_eq!(already_aware, Some(SCENE));

        // The old context is an opaque handle. A failed switch leaves it alone.
        for (supported, expected) in [(&[-4, -3][..], -4), (&[-3][..], -3)] {
            let current = Cell::new(42);
            let set = |context| {
                if context == 42 || supported.contains(&context) { current.replace(context) } else { 0 }
            };
            for result in [Some(SCENE), None] {
                let light = with_screen_dpi(false, &set, || {
                    assert_eq!(current.get(), expected);
                    result
                });
                assert_eq!(current.get(), 42);
                assert_eq!(light, result);
            }
        }
    }

    /// Make a hidden popup in physical pixels, then measure it starting from an unaware thread.
    #[test]
    fn a_look_keeps_the_whole_client_and_its_screen_origin() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP};
        use windows::core::w;

        let was = set_thread_dpi(-4);
        if was == 0 {
            eprintln!("skipped: no per-monitor v2 context for the test window");
            return;
        }
        // SAFETY: a predefined class, no parent or menu. Only this thread uses the hidden window.
        let window = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP, 160, 80, 640, 360, None, None, None, None)
        };
        let Ok(window) = window else {
            set_thread_dpi(was);
            eprintln!("skipped: could not create the hidden test window");
            return;
        };
        let unaware = set_thread_dpi(-1);
        let measured = with_screen_dpi(thread_is_per_monitor(), &set_thread_dpi, || client(window));
        // SAFETY: the test owns this window and has finished with it.
        let _ = unsafe { DestroyWindow(window) };
        set_thread_dpi(was);
        if unaware == 0 {
            eprintln!("skipped: could not start the look unaware");
            return;
        }
        assert_eq!(measured, Some(RECT { left: 160, top: 80, right: 800, bottom: 440 }));
    }

    /// GDI's picture is black until GDI is done with it, and it is read only then.
    #[test]
    fn a_picture_is_read_once_gdi_is_done_with_it() {
        let mut texels = [0u8; 16];
        let at = texels.as_mut_ptr();
        // SAFETY: the sixteen bytes there, written before they are read.
        unsafe {
            assert_eq!(light_drawn(false, || true, at, 16), None, "no copy");
            assert_eq!(light_drawn(true, || false, at, 16), None, "not done");
            assert_eq!(light_drawn(true, || true, std::ptr::null(), 16), None, "no texels");
            let done = || {
                at.write_bytes(200, 16);
                true
            };
            assert_eq!(light_drawn(true, done, at, 16), Some(Light { mean: 200.0, dark: 0.0 }));
        }
    }

    /// The copy itself, from a picture in memory in place of the screen, black on its right half.
    #[test]
    fn a_copy_is_as_bright_as_what_it_is_of() {
        let [across, down] = PLACES.map(|n| 2 * n);
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: across,
            biHeight: -down,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        // SAFETY: a picture of our own, filled before it is copied and let go after.
        unsafe {
            let from = CreateCompatibleDC(None);
            assert!(!from.is_invalid());
            let mut texels = std::ptr::null_mut();
            let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
            let picture = CreateDIBSection(Some(from), &info, DIB_RGB_COLORS, &mut texels, None, 0).expect("a picture");
            let all = std::slice::from_raw_parts_mut(texels.cast::<u8>(), (across * down * 4) as usize);
            for (i, texel) in all.chunks_exact_mut(4).enumerate() {
                texel.fill(if i as i32 % across < across / 2 { 200 } else { 0 });
            }
            let before = SelectObject(from, picture.into());
            assert_eq!(light_in(from, POINT::default(), [across, down]), Some(Light { mean: 100.0, dark: 0.5 }));
            assert_eq!(light_in(from, POINT::default(), [across / 2, down]), Some(Light { mean: 200.0, dark: 0.0 }));
            SelectObject(from, before);
            let _ = DeleteObject(picture.into());
            let _ = DeleteDC(from);
        }
        // Nothing to copy from.
        assert_eq!(light_in(HDC::default(), POINT::default(), [across, down]), None);
    }

    #[test]
    fn both_retry_hints_name_the_apply_button_in_each_language() {
        use larp_core::i18n::{display_width, languages, lookup_for};
        for (tag, _) in languages() {
            let apply = lookup_for(tag, "look.foot.apply").expect("Apply button");
            for key in ["overlay.fg_black_help", "status.fg_black"] {
                let hint = lookup_for(tag, key).expect("retry hint");
                assert!(hint.contains(apply), "{tag} {key} omits {apply:?}");
                assert!(display_width(hint) <= 180, "{tag} {key} is too wide");
            }
        }
    }

    #[test]
    fn what_the_player_asks_for_again_stays() {
        let state = State::new();
        assert!(!state.asked_anew() && !state.leave.load(Relaxed));
        assert_eq!(*state.request.lock().expect("local state"), 1);
        state.off.store(true, Relaxed);
        assert!(state.asked_anew());
        assert!(!state.off.load(Relaxed) && state.leave.load(Relaxed));
    }

    #[test]
    fn screen_checks_require_an_explicit_request() {
        let of = |v: &str| asked_in(Some(std::ffi::OsStr::new(v)));
        assert_eq!(asked_in(None), Asked::Off);
        assert_eq!(["0", "off", "", "typo"].map(of), [Asked::Off; 4]);
        assert_eq!(["1", " ON ", "yes", "true"].map(of), [Asked::On; 4]);
        assert_eq!(of(" Pretend "), Asked::Pretend);
    }

    #[test]
    fn a_texel_is_as_bright_as_its_brightest_colour() {
        assert_eq!([0x3c00, 0x3800, 0x0000, 0xbc00, 0x7e00].map(half), [1.0, 0.5, 0.0, 0.0, 0.0]);
        assert_eq!(light(DXGI_FORMAT_R8G8B8A8_UNORM, false, &[1, 200, 3, 255]), 200.0);
        assert_eq!(light(DXGI_FORMAT_B8G8R8A8_UNORM, true, &[0, 0, 0, 255]), 0.0);
        let ten = (512u32 << 20 | 3 << 30).to_le_bytes();
        assert!((light(DXGI_FORMAT_R10G10B10A2_UNORM, false, &ten) - 127.6).abs() < 0.1);
        // HDR10's codes for 100 nits, a third of a nit and none.
        assert!((nits(520.0 / 1023.0) - 100.0).abs() < 1.0);
        let hdr = [520u32, 104, 0].map(|code| light(DXGI_FORMAT_R10G10B10A2_UNORM, true, &(code << 10).to_le_bytes()));
        assert!((hdr[0] - 125.9).abs() < 1.0 && (1.0..6.0).contains(&hdr[1]) && hdr[2] == 0.0, "{hdr:?}");
        let sixteen = [0u8, 0, 0, 0x3c, 0, 0, 0, 0x3c];
        assert!((light(DXGI_FORMAT_R16G16B16A16_FLOAT, true, &sixteen) - 113.7).abs() < 0.5);
        assert_eq!(Light::of([0.0, 100.0, 5.0, 255.0].into_iter()), Some(Light { mean: 90.0, dark: 0.5 }));
        assert_eq!(Light::of(std::iter::empty()), None);
    }

    // On failure the test must not unwind through the objects the GPU may still use.
    fn completed_copy<T>(result: windows::core::Result<crate::slfg::Drained>, held: T) -> Option<T> {
        if matches!(result, Ok(crate::slfg::Drained::Reached)) {
            return Some(held);
        }
        std::mem::forget(held);
        eprintln!("screen check test: row copy did not finish ({result:?})");
        None
    }

    #[test]
    fn the_row_copy_test_keeps_its_resources_on_an_unconfirmed_submission() {
        use crate::slfg::Drained;
        use std::cell::Cell;

        struct Held<'a>(&'a Cell<bool>);
        impl Drop for Held<'_> {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }

        let dropped = Cell::new(false);
        for result in [Err(windows::core::Error::empty()), Ok(Drained::TimedOut), Ok(Drained::Failed), Ok(Drained::DeviceRemoved)] {
            assert!(completed_copy(result, Held(&dropped)).is_none());
            assert!(!dropped.get());
        }
        drop(completed_copy(Ok(Drained::Reached), Held(&dropped)).expect("completed"));
        assert!(dropped.get());
    }

    /// Rows of a picture that is black on its right half, read on the card.
    #[test]
    fn rows_of_a_picture_say_how_bright_it_is() {
        let Some(host) = crate::host::host() else {
            eprintln!("skipped: no host GPU here");
            return;
        };
        const SIZE: [u32; 2] = [1282, 90];
        let device = &host.device;
        for format in [DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT] {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(SIZE[0]),
                Height: SIZE[1],
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                ..Default::default()
            };
            let picture = crate::dlssfg::texture(&desc, D3D12_RESOURCE_STATE_RENDER_TARGET).expect("a picture");
            let buffer = readback(device, u64::from(pitch(SIZE, format) * ROWS)).expect("room for rows");
            // SAFETY: our queue and list. Keep every object until the fence confirms completion.
            let buffer = unsafe {
                let heap: ID3D12DescriptorHeap = device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() })
                    .expect("a heap");
                let view = heap.GetCPUDescriptorHandleForHeapStart();
                device.CreateRenderTargetView(&picture, None, view);
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                    .expect("a queue");
                let reader = Reader::new(device).expect("a list");
                reader.allocator.Reset().expect("reset");
                reader.list.Reset(&reader.allocator, None).expect("reset");
                reader.list.ClearRenderTargetView(view, &[0.0, 0.0, 0.0, 1.0], None);
                let left = RECT { left: 0, top: 0, right: 641, bottom: 90 };
                reader.list.ClearRenderTargetView(view, &[0.1, 0.8, 0.2, 1.0], Some(&[left]));
                let to = crate::host::transition(&picture, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
                reader.list.ResourceBarrier(&[to]);
                copy_rows(&reader.list, &picture, &buffer, SIZE, format);
                reader.list.Close().expect("closed");
                queue.ExecuteCommandLists(&[Some(windows::core::Interface::cast(&reader.list).expect("a list"))]);
                let result = queue.Signal(&reader.fence, 1).map(|()| {
                    crate::slfg::wait_fence(device, &reader.fence, 1, "screen check test row copy")
                });
                let (buffer, ..) = completed_copy(result, (buffer, reader, queue, heap, picture)).expect("row copy finished");
                buffer
            };
            let light = light_of(&buffer, (SIZE, format, false), 0.0).expect("rows");
            // (In floats 0.8 is 64 nits.)
            let mean = if format == DXGI_FORMAT_R16G16B16A16_FLOAT { 51.1 } else { 102.0 };
            assert!((light.mean - mean).abs() < 1.5 && (light.dark - 0.5).abs() < 0.01, "{format:?}: {light:?}");
        }
    }
}
