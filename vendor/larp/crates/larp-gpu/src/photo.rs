//! Photos: the picture the title asks to have saved (its photo mode's
//! shutter, `larp_hle::modules::display`), as a PNG file.
//!
//! The title's call leaves a [`Shot`] here, a file for it already made under
//! a name that is not a picture's, and returns. The next present copies the picture it shows, the title's planes
//! together and nothing of the layer's own over them (`crate::overlay` is
//! drawn after the copy), into a buffer the processor reads. A thread of the
//! photo's own waits for that copy, turns it into 8-bit sRGB and writes the
//! file, so neither the title's call nor the present waits for the card, the
//! compression or the disk.
//!
//! Whatever becomes of a shot, the one who asked is told once. The file gets
//! the picture's name only when the whole picture is on the disk, so also a
//! sudden end of the process leaves no picture that is cut off; a file that
//! did not come to that is removed.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D12::{D3D12_RANGE, D3D12_SUBRESOURCE_FOOTPRINT, ID3D12Fence, ID3D12Resource};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::capture::PixelEncoding;
use crate::host::{CardWaitOutcome, WaitSlice};

/// Photos that may be under way at the same time, from the moment one is
/// accepted: each holds a whole picture.
const MOST_SAVING: usize = 2;
/// A shot no present has taken for this long is given up when the next one
/// is asked for.
const STALE: Duration = Duration::from_secs(5);
/// How long the card may take for the copy, in seconds.
const CARD_SECONDS: u32 = 20;

/// Why a photo was not saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    DiskFull,
    /// The file could not be written.
    Write(std::io::ErrorKind),
    /// The picture has a format or a size that is not read.
    Picture,
    /// The card did not finish the copy.
    Card,
    /// No present took the shot, or its thread ended early.
    Lost,
}

impl Why {
    pub fn of(error: &std::io::Error) -> Self {
        // ERROR_HANDLE_DISK_FULL and ERROR_DISK_FULL.
        match error.raw_os_error() {
            Some(39 | 112) => Self::DiskFull,
            _ if error.kind() == std::io::ErrorKind::StorageFull => Self::DiskFull,
            _ => Self::Write(error.kind()),
        }
    }
}

type Tell = Box<dyn FnOnce(Result<(), Why>) + Send>;

/// A photo asked for: its new, empty file, and whom to tell how it went.
pub struct Shot {
    file: Option<File>,
    /// Where `file` is until it is whole. `None` once the outcome is settled.
    part: Option<PathBuf>,
    /// The picture's own name.
    path: PathBuf,
    tell: Option<Tell>,
    /// Its place among the [`MOST_SAVING`], from [`Queue::ask`] on.
    place: Option<Place>,
}

impl Shot {
    /// `file` is the new, empty file at `part`, in the folder of `path`, the
    /// name it gets once the picture is in it; `tell` is called once, on any
    /// thread.
    pub fn new(
        file: File,
        part: PathBuf,
        path: PathBuf,
        tell: impl FnOnce(Result<(), Why>) + Send + 'static,
    ) -> Self {
        Self { file: Some(file), part: Some(part), path, tell: Some(Box::new(tell)), place: None }
    }

    /// Takes the shot back: its file goes and nobody is told.
    pub fn withdraw(mut self) {
        self.tell = None;
    }

    fn write(mut self, png: &[u8]) {
        match self.publish(png) {
            Ok(()) => {
                self.part = None;
                self.told(Ok(()));
            }
            Err(e) => self.fail(Why::of(&e)),
        }
    }

    fn publish(&mut self, png: &[u8]) -> std::io::Result<()> {
        let (Some(mut file), Some(part)) = (self.file.take(), &self.part) else {
            return Err(std::io::ErrorKind::NotFound.into());
        };
        // On the disk before it has its name, and before anyone is told.
        file.write_all(png)?;
        file.sync_all()?;
        drop(file);
        rename_new(part, &self.path)
    }

    fn fail(mut self, why: Why) {
        self.let_go(why);
    }

    fn let_go(&mut self, why: Why) {
        // Closed first: an open file is not removed at once.
        self.file = None;
        if let Some(part) = self.part.take() {
            if let Err(e) = std::fs::remove_file(part) {
                tracing::debug!(error = %e, "photo: its unfinished file was not removed");
            }
            self.told(Err(why));
        }
    }

    fn told(&mut self, how: Result<(), Why>) {
        if let Some(tell) = self.tell.take() {
            tell(how);
        }
    }
}

impl Drop for Shot {
    fn drop(&mut self) {
        self.let_go(Why::Lost);
    }
}

/// Gives the file at `from` the name `to` in the same folder, unless there is
/// a file of that name, which `std::fs::rename` would replace.
fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    let wide = |path: &Path| path.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (from, to) = (wide(from), wide(to));
    // SAFETY: two paths that end in a NUL and live through the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// The shot the next present takes.
struct Queue {
    /// Whether one waits: all that a present without one reads. Relaxed: the
    /// shot itself is read under the lock, and a present that sees the flag
    /// late leaves the shot to the next.
    wanted: AtomicBool,
    waiting: Mutex<Option<(Shot, Instant)>>,
    /// The places taken, by the shot that waits and by those being written.
    places: &'static AtomicUsize,
}

impl Queue {
    const fn new(places: &'static AtomicUsize) -> Self {
        Self { wanted: AtomicBool::new(false), waiting: Mutex::new(None), places }
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, Option<(Shot, Instant)>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether a shot asked for at `now` would be refused; one that waited for
    /// [`STALE`] is given up.
    fn busy(&self, now: Instant) -> bool {
        let mut waiting = self.waiting();
        let stale = waiting.take_if(|(_, asked)| now.saturating_duration_since(*asked) >= STALE);
        let busy = waiting.is_some();
        drop(waiting);
        // Not under the lock: it removes a file and tells.
        drop(stale);
        busy || self.places.load(Ordering::Relaxed) >= MOST_SAVING
    }

    fn ask(&self, mut shot: Shot, now: Instant) -> Result<(), Shot> {
        let mut waiting = self.waiting();
        if waiting.is_some() {
            return Err(shot);
        }
        // Taken here and not when the writing begins: a request that is
        // accepted can always be written.
        shot.place = Place::take(self.places);
        if shot.place.is_none() {
            return Err(shot);
        }
        *waiting = Some((shot, now));
        // Under the lock, as in `take`: the flag and the shot change together.
        self.wanted.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn take(&self) -> Option<Shot> {
        let mut waiting = self.waiting();
        self.wanted.store(false, Ordering::Relaxed);
        waiting.take().map(|(shot, _)| shot)
    }
}

static QUEUE: Queue = Queue::new(&PLACES);
static PLACES: AtomicUsize = AtomicUsize::new(0);

/// Whether a photo asked for now would be refused: an earlier one still
/// waits for its picture, or [`MOST_SAVING`] are under way.
pub fn busy() -> bool {
    QUEUE.busy(Instant::now())
}

/// Has the next present's picture saved as `shot`; gives it back if another
/// one waits already or [`MOST_SAVING`] are under way.
pub fn ask(shot: Shot) -> Result<(), Shot> {
    QUEUE.ask(shot, Instant::now())
}

/// Whether this present's picture is to be saved.
pub(crate) fn wanted() -> bool {
    QUEUE.wanted.load(Ordering::Relaxed)
}

/// The shot this present's picture is for.
pub(crate) fn take() -> Option<Shot> {
    QUEUE.take()
}

/// One of the [`MOST_SAVING`] places, free again when this is dropped.
struct Place(&'static AtomicUsize);

impl Place {
    fn take(places: &'static AtomicUsize) -> Option<Self> {
        // Relaxed: only a count, no other memory goes by it.
        places
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |taken| (taken < MOST_SAVING).then_some(taken + 1))
            .ok()
            .map(|_| Self(places))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A picture on its way from the card (`crate::capture::read_back`).
pub(crate) struct Taken {
    pub(crate) buffer: ID3D12Resource,
    pub(crate) footprint: D3D12_SUBRESOURCE_FOOTPRINT,
    /// `None` for a format that is not read.
    pub(crate) encoding: Option<PixelEncoding>,
    /// The part (left, top, width, height) of the picture that the title's
    /// is squeezed into, for a window of another shape
    /// (`crate::planes::aspect_viewport`).
    pub(crate) part: Option<[f32; 4]>,
    /// `fence` reaches `value` once the copy into `buffer` has run.
    pub(crate) fence: ID3D12Fence,
    pub(crate) value: u64,
}

/// Saves `taken` as `shot` on a thread of its own. The caller keeps the
/// buffer alive for the card (`crate::host::retire`): if there is no thread,
/// everything given here is dropped at once.
pub(crate) fn save(mut shot: Shot, taken: Taken) {
    let work = move || {
        // Dropped last: the picture is gone when its place is free.
        let _place = shot.place.take();
        let taken = taken;
        match taken.png() {
            Ok(png) => shot.write(&png),
            Err(why) => shot.fail(why),
        }
    };
    if let Err(e) = std::thread::Builder::new().name("photo".into()).spawn(work) {
        tracing::warn!(error = %e, "photo: no thread to save it on");
    }
}

impl Taken {
    fn png(&self) -> Result<Vec<u8>, Why> {
        let encoding = self.encoding.ok_or(Why::Picture)?;
        if !reached(&self.fence, self.value) {
            return Err(Why::Card);
        }
        let f = &self.footprint;
        // The buffer ends with the last row's pixels, not with its pitch
        // (`GetCopyableFootprints`).
        // SAFETY: a plain query of a live resource.
        let held = unsafe { self.buffer.GetDesc() }.Width as usize;
        let len = (f.RowPitch as usize).checked_mul(f.Height as usize).ok_or(Why::Picture)?.min(held);
        let mut data = std::ptr::null_mut();
        let read = D3D12_RANGE { Begin: 0, End: len };
        // SAFETY: a readback buffer; the copy into it has run (waited for above).
        unsafe { self.buffer.Map(0, Some(&read), Some(&mut data)) }.map_err(|_| Why::Card)?;
        // SAFETY: mapped until the `Unmap` below, `len` at most the buffer's size.
        let rows = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
        let peak = crate::hdr::display_info().map_or(PEAK_UNKNOWN, |[_, peak, _]| peak);
        let lines = scanlines(f.Width, f.Height, f.RowPitch as usize, encoding, peak, rows);
        // SAFETY: mapped above; `rows` is not used after this.
        unsafe { self.buffer.Unmap(0, Some(&D3D12_RANGE::default())) };
        let mut lines = lines.ok_or(Why::Picture)?;
        if let Some(part) = self.part {
            lines = filled(&lines, f.Width as usize, f.Height as usize, part);
        }
        filter_up(&mut lines, f.Width as usize * 3 + 1);
        Ok(crate::capture::png(f.Width, f.Height, &lines))
    }
}

/// Waits until `fence` has reached `value`; false if the card was lost or
/// took longer than [`CARD_SECONDS`].
fn reached(fence: &ID3D12Fence, value: u64) -> bool {
    struct Event(HANDLE);
    impl Drop for Event {
        fn drop(&mut self) {
            // SAFETY: our own event, closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
    // SAFETY: a plain query; a lost device's fences read as the largest value.
    let lost = || unsafe { fence.GetCompletedValue() } == u64::MAX;
    // SAFETY: as above.
    if unsafe { fence.GetCompletedValue() } < value {
        // SAFETY: plain creation of an event of ours.
        let Ok(event) = (unsafe { CreateEventW(None, true, false, None) }) else { return false };
        let event = Event(event);
        // SAFETY: a live fence and event.
        if unsafe { fence.SetEventOnCompletion(value, event.0) }.is_err() {
            return false;
        }
        let waited = crate::host::wait_card_bounded(
            CARD_SECONDS,
            // SAFETY: our event, open until this returns.
            |_| WaitSlice::from_win32(unsafe { WaitForSingleObject(event.0, 1_000) }),
            lost,
        );
        if waited != CardWaitOutcome::Signaled {
            tracing::warn!(?waited, seconds = CARD_SECONDS, "photo: the card did not finish the picture's copy");
            return false;
        }
    }
    !lost()
}

/// The peak a picture in HDR is taken to be graded for when the display's is
/// not known, in nits.
const PEAK_UNKNOWN: f32 = 1000.0;

/// The picture `width`x`height` of `encoding` whose rows start every `pitch`
/// bytes in `rows`, as a PNG's lines: a filter byte 0, then 8-bit sRGB. An
/// HDR10 picture is graded for a display of `peak` nits. `None` if `rows` is
/// too short or the size is none.
fn scanlines(
    width: u32,
    height: u32,
    pitch: usize,
    encoding: PixelEncoding,
    peak: f32,
    rows: &[u8],
) -> Option<Vec<u8>> {
    let ten_bit = |rgb: &dyn Fn(u32) -> [u8; 3]| {
        let row = (width as usize).checked_mul(4)?;
        let last = (height as usize).checked_sub(1)?.checked_mul(pitch)?;
        if row == 0 || pitch < row || rows.len() < last.checked_add(row)? {
            return None;
        }
        let mut lines = Vec::with_capacity((width as usize * 3 + 1).checked_mul(height as usize)?);
        for y in 0..height as usize {
            lines.push(0);
            for p in rows[y * pitch..][..row].chunks_exact(4) {
                lines.extend(rgb(u32::from_le_bytes([p[0], p[1], p[2], p[3]])));
            }
        }
        Some(lines)
    };
    match encoding {
        PixelEncoding::Rgb10A2Pq => {
            let sdr = HdrToSdr::new(peak);
            ten_bit(&|word| sdr.rgb(word))
        }
        // The window shows these codes as it shows an 8-bit picture's.
        PixelEncoding::Rgb10A2Sdr => {
            ten_bit(&|word| [0, 10, 20].map(|shift| (((word >> shift & 0x3ff) * 255 + 511) / 1023) as u8))
        }
        _ if pitch < width as usize * encoding.bpp() => None,
        _ => crate::capture::png_rows_encoded(width, height, pitch, encoding, rows, true).map(|(_, _, lines)| lines),
    }
}

/// HDR10 pixels (PQ, BT.2020) as 8-bit sRGB: up to most of diffuse white the
/// light is kept as it is, above it is rolled off so that the brightest the
/// title grades for is white. The largest channel sets the roll-off for all
/// three, which keeps the hue.
struct HdrToSdr {
    /// A 10-bit code's light, 1 at diffuse white.
    light: Vec<f32>,
    /// The sRGB code of a light from 0 to 1 in steps of 1/65535.
    code: Vec<u8>,
    /// How strongly the light above [`Self::KNEE`] is pressed together.
    press: f32,
}

impl HdrToSdr {
    /// Diffuse white on an HDR10 display, in nits (ITU-R BT.2408).
    const WHITE_NITS: f32 = 203.0;
    const KNEE: f32 = 0.6;

    fn new(peak_nits: f32) -> Self {
        // SMPTE ST 2084.
        let light = |code: u32| {
            const M1: f64 = 2610.0 / 16384.0;
            const M2: f64 = 2523.0 / 32.0;
            const C1: f64 = 3424.0 / 4096.0;
            const C2: f64 = 2413.0 / 128.0;
            const C3: f64 = 2392.0 / 128.0;
            let p = (f64::from(code) / 1023.0).powf(1.0 / M2);
            let nits = 10_000.0 * ((p - C1).max(0.0) / (C2 - C3 * p)).powf(1.0 / M1);
            (nits / f64::from(Self::WHITE_NITS)) as f32
        };
        let code = |step: u32| {
            let v = f64::from(step) / 65535.0;
            let v = if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
            (v * 255.0).round() as u8
        };
        // `rolled(peak)` is 1; a peak below diffuse white presses nothing.
        let peak = (peak_nits / Self::WHITE_NITS).max(1.0);
        Self {
            light: (0..1024).map(light).collect(),
            code: (0..=65535).map(code).collect(),
            press: 1.0 / (1.0 - Self::KNEE) - 1.0 / (peak - Self::KNEE),
        }
    }

    fn rolled(&self, light: f32) -> f32 {
        let above = light - Self::KNEE;
        if above <= 0.0 { light } else { Self::KNEE + above / (1.0 + above * self.press) }
    }

    fn rgb(&self, word: u32) -> [u8; 3] {
        let [r, g, b] = [0, 10, 20].map(|shift| self.light[(word >> shift & 0x3ff) as usize]);
        // BT.2020 to BT.709; what BT.709 has no colour for is cut at 0.
        let rgb = [
            1.660_491 * r - 0.587_641 * g - 0.072_850 * b,
            -0.124_550 * r + 1.132_900 * g - 0.008_350 * b,
            -0.018_151 * r - 0.100_579 * g + 1.118_730 * b,
        ]
        .map(|c: f32| c.max(0.0));
        let most = rgb[0].max(rgb[1]).max(rgb[2]);
        let scale = if most > 0.0 { self.rolled(most) / most } else { 0.0 };
        rgb.map(|c| self.code[((c * scale).min(1.0) * 65535.0 + 0.5) as usize])
    }
}

/// The part `[left, top, width, height]` of the picture `lines` (of
/// [`scanlines`]) spread over all of it, between the pixels in a straight line.
fn filled(lines: &[u8], width: usize, height: usize, part: [f32; 4]) -> Vec<u8> {
    let stride = width * 3 + 1;
    // For each pixel of a side: the two it lies between and the second's
    // share in 256ths.
    let between = |start: f32, long: f32, size: usize| -> Vec<(usize, usize, u32)> {
        let first = start.max(0.0);
        let last = (start + long - 1.0).min(size as f32 - 1.0).max(first);
        (0..size)
            .map(|i| {
                let at = (start + (i as f32 + 0.5) * long / size as f32 - 0.5).clamp(first, last);
                let low = (at as usize).min(size - 1);
                (low, (low + 1).min(size - 1), ((at - low as f32) * 256.0) as u32)
            })
            .collect()
    };
    let columns = between(part[0], part[2], width);
    let mut out = Vec::with_capacity(lines.len());
    for (top, bottom, down) in between(part[1], part[3], height) {
        let (top, bottom) = (&lines[top * stride + 1..][..stride - 1], &lines[bottom * stride + 1..][..stride - 1]);
        out.push(0);
        for &(left, right, over) in &columns {
            for c in 0..3 {
                let along = |row: &[u8]| u32::from(row[left * 3 + c]) * (256 - over) + u32::from(row[right * 3 + c]) * over;
                out.push(((along(top) * (256 - down) + along(bottom) * down + (1 << 15)) >> 16) as u8);
            }
        }
    }
    out
}

/// Turns lines of `stride` bytes with filter 0 into the same picture's with
/// PNG's filter 2 (each byte less the one above it), which compress better.
fn filter_up(lines: &mut [u8], stride: usize) {
    for y in (1..lines.len() / stride).rev() {
        let (above, line) = lines[(y - 1) * stride..].split_at_mut(stride);
        line[0] = 2;
        for (byte, above) in line[1..stride].iter_mut().zip(&above[1..]) {
            *byte = byte.wrapping_sub(*above);
        }
    }
}

#[cfg(test)]
#[path = "photo_tests.rs"]
mod tests;
